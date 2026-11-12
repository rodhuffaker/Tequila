//! Minimal menu-bar presentation over an unchanged client bitmap.
use super::{paint, place, state::ProcessState, window::fail};
use crate::{evidence::Evidence, registry::Registry};
use std::sync::Arc;
use tequila_gdi::{Bitmap, Rect};
use tequila_host::{DisplayEvent, Host, Key, PointerButton};
use tequila_window::{MenuItem, Menus};

pub const MENU_ATTACH: &str = "MENU.ATTACH";
pub const MENU_DRAW: &str = "MENU.DRAW";
const BAR: i32 = 19;
const ROW: i32 = 22;
const MAX_VISIBLE_ROWS: usize = 8;

fn trace_enabled<H: Host>(s: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_MENU_TRACE").is_some()
            || s.env_get("TEQUILA_MENU_TRACE").is_some_and(|value| {
                !matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "" | "0" | "false" | "off"
                )
            })
    })
}
#[derive(Default, Clone)]
pub(crate) struct Interaction {
    point: (i32, i32),
    popup_origin: (i32, i32),
    levels: Vec<Level>,
    popup: bool,
    alt_pending: bool,
    swallowed: std::collections::HashSet<Key>,
    consume_release: bool,
    menu_char: Option<(u64, u16)>,
}
#[derive(Clone, PartialEq, Eq)]
struct Level {
    menu: u64,
    selected: Option<usize>,
    scroll: usize,
}
fn enabled(item: &MenuItem) -> bool {
    item.disabled == 0 && !item.separator
}
fn first(menus: &Menus, menu: u64) -> Option<usize> {
    menus.get(menu)?.iter().position(enabled)
}
fn mnemonic(text: &str) -> Option<char> {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            let next = chars.next()?;
            if next != '&' {
                return Some(next.to_ascii_lowercase());
            }
        }
    }
    None
}
impl Interaction {
    fn activate(&mut self, menus: &Menus, root: u64) {
        self.levels = vec![Level {
            menu: root,
            selected: first(menus, root),
            scroll: 0,
        }];
    }
    fn step(&mut self, menus: &Menus, delta: isize) {
        let Some(level) = self.levels.last_mut() else {
            return;
        };
        let Some(items) = menus.get(level.menu) else {
            return;
        };
        let count = items.len();
        if count == 0 {
            level.selected = None;
            return;
        }
        let start = level
            .selected
            .map(|i| i as isize)
            .unwrap_or(if delta > 0 { -1 } else { 0 });
        level.selected = (1..=count)
            .map(|n| (start + delta * n as isize).rem_euclid(count as isize) as usize)
            .find(|&i| enabled(&items[i]));
        if let Some(selected) = level.selected {
            if selected < level.scroll {
                level.scroll = selected;
            }
            if selected >= level.scroll + MAX_VISIBLE_ROWS {
                level.scroll = selected + 1 - MAX_VISIBLE_ROWS;
            }
        }
    }
    fn choose(&mut self, menus: &Menus, keyboard: bool) -> Option<u32> {
        let level = self.levels.last()?;
        let item = menus.get(level.menu)?.get(level.selected?)?;
        if !enabled(item) {
            return None;
        }
        if let Some(menu) = item.submenu {
            // Public menu mutations can change the tree while it is open.
            if self.levels.len() < 64
                && !self.levels.iter().any(|l| l.menu == menu)
                && menus.get(menu).is_some()
            {
                self.levels.push(Level {
                    menu,
                    selected: if keyboard { first(menus, menu) } else { None },
                    scroll: 0,
                });
            }
            None
        } else {
            let command = item.command;
            self.levels.clear();
            Some(command)
        }
    }
    fn open(&mut self, menus: &Menus) {
        if self
            .levels
            .last()
            .and_then(|l| menus.get(l.menu)?.get(l.selected?))
            .is_some_and(|i| i.submenu.is_some())
        {
            self.choose(menus, true);
        }
    }
    fn validate(&mut self, menus: &Menus, root: u64) {
        if self
            .levels
            .first()
            .is_some_and(|l| l.menu != root || menus.get(root).is_none())
        {
            self.levels.clear();
        }
        for depth in 1..self.levels.len() {
            let parent = &self.levels[depth - 1];
            if !menus
                .get(parent.menu)
                .and_then(|items| items.get(parent.selected?))
                .is_some_and(|i| {
                    i.submenu == Some(self.levels[depth].menu)
                        && menus.get(self.levels[depth].menu).is_some()
                })
            {
                self.levels.truncate(depth);
                break;
            }
        }
    }
    fn key(
        &mut self,
        menus: &Menus,
        root: u64,
        key: Key,
        pressed: bool,
        alt: bool,
    ) -> (bool, Option<u32>) {
        self.validate(menus, root);
        if key == Key::Alt {
            if pressed {
                if !alt {
                    self.alt_pending = true;
                }
            } else if self.alt_pending {
                if self.levels.is_empty() {
                    self.activate(menus, root);
                } else {
                    self.levels.clear();
                }
                self.alt_pending = false;
            }
            return (true, None);
        }
        if !pressed {
            return (self.swallowed.remove(&key), None);
        }
        if self.swallowed.contains(&key) && (key == Key::Function(10) || self.levels.is_empty()) {
            return (true, None);
        }
        if alt {
            self.alt_pending = false;
        }
        // System shortcuts must still reach the normal input path.
        if alt && matches!(key, Key::Function(4) | Key::Tab | Key::Space) {
            self.levels.clear();
            return (false, None);
        }
        // Alt and a letter that no item of the bar has as its mnemonic is not
        // the menu's: it goes on to the window (a dialog's own mnemonics, say)
        // and the menu is not opened. The window is still told with
        // `WM_MENUCHAR`, as Windows does for a key the menu does not want.
        if let (true, true, Key::Letter(c)) = (self.levels.is_empty(), alt, key) {
            let wanted = c.to_ascii_lowercase();
            let bar_has = menus.get(root).is_some_and(|items| {
                items
                    .iter()
                    .any(|i| enabled(i) && mnemonic(&i.text) == Some(wanted))
            });
            if !bar_has {
                self.menu_char = Some((root, c as u16));
                return (false, None);
            }
        }
        let mut command = None;
        if key == Key::Function(10) {
            if self.levels.is_empty() {
                self.activate(menus, root);
            } else {
                self.levels.clear();
            }
        } else if self.levels.is_empty() && !(alt && matches!(key, Key::Letter(_))) {
            return (false, None);
        } else {
            if self.levels.is_empty() {
                self.activate(menus, root);
            }
            match key {
                Key::Escape => {
                    self.levels.pop();
                }
                Key::Enter => {
                    command = self.choose(menus, true);
                }
                Key::Down | Key::Up => {
                    if self.levels.len() == 1 {
                        self.open(menus);
                    } else {
                        self.step(menus, if key == Key::Down { 1 } else { -1 });
                    }
                }
                Key::Right => {
                    let opens = self
                        .levels
                        .last()
                        .and_then(|l| menus.get(l.menu)?.get(l.selected?))
                        .is_some_and(|i| enabled(i) && i.submenu.is_some());
                    if self.levels.len() > 1 && opens {
                        self.open(menus);
                    } else {
                        let open = self.levels.len() > 1;
                        self.levels.truncate(1);
                        self.step(menus, 1);
                        if open {
                            self.open(menus);
                        }
                    }
                }
                Key::Left => {
                    if self.levels.len() > 2 {
                        self.levels.pop();
                    } else {
                        let open = self.levels.len() > 1;
                        self.levels.truncate(1);
                        self.step(menus, -1);
                        if open {
                            self.open(menus);
                        }
                    }
                }
                Key::Home | Key::End => {
                    if let Some(level) = self.levels.last_mut() {
                        level.selected = menus.get(level.menu).and_then(|items| {
                            if key == Key::Home {
                                items.iter().position(enabled)
                            } else {
                                items.iter().rposition(enabled)
                            }
                        });
                    }
                }
                Key::Letter(c) => {
                    let level = self.levels.last_mut().unwrap();
                    if let Some(index) = menus.get(level.menu).and_then(|items| {
                        items.iter().position(|i| {
                            enabled(i) && mnemonic(&i.text) == Some(c.to_ascii_lowercase())
                        })
                    }) {
                        level.selected = Some(index);
                        command = self.choose(menus, true);
                    } else {
                        self.menu_char = Some((level.menu, c as u16));
                    }
                }
                _ => {}
            }
        }
        self.swallowed.insert(key);
        (true, command)
    }
}
pub(super) fn height<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) -> i32 {
    s.windows
        .lock()
        .expect("windows mutex")
        .window(hwnd)
        .map_or(0, |w| w.menu_height())
}
fn attached<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) -> u64 {
    let attached = s
        .windows
        .lock()
        .expect("windows mutex")
        .window(hwnd)
        .filter(|w| w.menu_height() != 0)
        .map_or(0, |w| w.id);
    if attached != 0 {
        attached
    } else {
        s.tracked_menus
            .lock()
            .expect("tracked menus mutex")
            .get(&hwnd)
            .copied()
            .unwrap_or(0)
    }
}

/// Whether the menu compositor contributes a frame outside the client
/// bitmap for this window.
pub(super) fn has_present_overlay<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) -> bool {
    attached(s, hwnd) != 0
}

pub(super) fn track<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    menu: u64,
    flags: u32,
    x: i32,
    y: i32,
) -> bool {
    if s.menus.lock().expect("menus mutex").get(menu).is_none() {
        return false;
    }
    let requested_point = (x, y);
    let origin = s
        .windows
        .lock()
        .expect("windows mutex")
        .client_origin(hwnd)
        .unwrap_or_default();
    let (width, height) = {
        let menus = s.menus.lock().expect("menus mutex");
        let width = menus
            .get(menu)
            .map(|items| {
                items
                    .iter()
                    .map(|i| {
                        label(&i.text).chars().count().min(1000) as i32 * tequila_gdi::GLYPH_WIDTH
                            + 44
                    })
                    .max()
                    .unwrap_or(80)
                    .max(80)
            })
            .unwrap_or(80);
        let rows = menus
            .get(menu)
            .map_or(0, |items| items.len())
            .min(MAX_VISIBLE_ROWS) as i32;
        (width, rows * ROW)
    };
    let mut x = x - origin.0;
    let mut y = y - origin.1;
    if flags & 0x0008 != 0 {
        x -= width;
    }
    // TPM_RIGHTALIGN
    else if flags & 0x0004 != 0 {
        x -= width / 2;
    } // TPM_CENTERALIGN
    if flags & 0x0020 != 0 {
        y -= height;
    }
    // TPM_BOTTOMALIGN
    else if flags & 0x0010 != 0 {
        y -= height / 2;
    } // TPM_VCENTERALIGN
    s.tracked_menus
        .lock()
        .expect("tracked menus mutex")
        .insert(hwnd, menu);
    s.tracked_results
        .lock()
        .expect("tracked results mutex")
        .remove(&hwnd);
    let mut states = s.menu_ui.lock().expect("menu ui mutex");
    let ui = states.entry(hwnd).or_default();
    ui.point = (x, y);
    ui.popup_origin = (x, y);
    ui.popup = true;
    // The button-up that opened a popup is still queued when TrackPopupMenu
    // enters its nested pump; do not treat it as an outside-click cancel.
    ui.consume_release = true;
    ui.levels = vec![Level {
        menu,
        selected: first(&s.menus.lock().expect("menus mutex"), menu),
        scroll: 0,
    }];
    if trace_enabled(s) {
        eprintln!(
            "MENU-TRACK hwnd={hwnd:#x} menu={menu:#x} flags={flags:#x} requested=({},{}) client_origin=({},{}) popup_origin=({x},{y}) size=({width},{height})",
            requested_point.0, requested_point.1, origin.0, origin.1
        );
    }
    true
}

/// Initializes tracked-popup state without invoking guest callbacks. Callers
/// may dispatch notifications after this function returns and all locks have
/// been released.
pub(super) fn begin_tracking<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    menu: u64,
    flags: u32,
    x: i32,
    y: i32,
) -> bool {
    track(s, hwnd, menu, flags, x, y)
}
pub(super) fn destroy_attached<H: Host>(s: &ProcessState<'_, H>, hwnd: u64) {
    let menu = attached(s, hwnd);
    if menu != 0 {
        s.menus.lock().expect("menus mutex").destroy(menu);
    }
    s.menu_ui.lock().expect("menu ui mutex").remove(&hwnd);
    s.tracked_menus
        .lock()
        .expect("tracked menus mutex")
        .remove(&hwnd);
    s.tracked_results
        .lock()
        .expect("tracked results mutex")
        .entry(hwnd)
        .or_insert(None);
}
fn label(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                out.push('&');
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}
#[derive(Clone)]
struct Cell {
    rect: Rect,
    item: MenuItem,
    bar: bool,
    depth: usize,
    index: usize,
}
fn layout(menus: &Menus, root: u64, ui: &Interaction, width: i32) -> Vec<Cell> {
    let mut cells = Vec::new();
    let mut x = if ui.popup { ui.popup_origin.0 } else { 0 };
    if let Some(items) = menus.get(root) {
        for (index, item) in items.iter().enumerate() {
            if ui.popup {
                let w = items
                    .iter()
                    .map(|i| {
                        label(&i.text).chars().count().min(1000) as i32 * tequila_gdi::GLYPH_WIDTH
                            + 44
                    })
                    .max()
                    .unwrap_or(80)
                    .max(80)
                    .min(width.max(0));
                let scroll = ui.levels.first().map_or(0, |l| l.scroll.min(items.len()));
                if index < scroll || index >= scroll + MAX_VISIBLE_ROWS {
                    continue;
                }
                let visible = index - scroll;
                cells.push(Cell {
                    rect: Rect::new(
                        x,
                        ui.popup_origin.1 + visible as i32 * ROW,
                        x + w,
                        ui.popup_origin.1 + (visible as i32 + 1) * ROW,
                    ),
                    item: item.clone(),
                    bar: false,
                    depth: 0,
                    index,
                });
                if index + 1 >= scroll + MAX_VISIBLE_ROWS {
                    break;
                }
            } else {
                let w = (label(&item.text).chars().count().min(1000) as i32
                    * tequila_gdi::GLYPH_WIDTH
                    + 20)
                    .max(24);
                cells.push(Cell {
                    rect: Rect::new(x, 0, x + w, BAR),
                    item: item.clone(),
                    bar: true,
                    depth: 0,
                    index,
                });
                x += w;
                if x >= width {
                    break;
                }
            }
        }
    }
    for depth in 1..ui.levels.len() {
        let parent = &ui.levels[depth - 1];
        let Some(anchor) = cells
            .iter()
            .find(|c| c.depth == depth - 1 && Some(c.index) == parent.selected)
        else {
            break;
        };
        let handle = ui.levels[depth].menu;
        if anchor.item.submenu != Some(handle) {
            break;
        }
        let anchor = anchor.rect;
        if let Some(items) = menus.get(handle) {
            let w = items
                .iter()
                .map(|i| {
                    label(&i.text).chars().count().min(1000) as i32 * tequila_gdi::GLYPH_WIDTH + 44
                })
                .max()
                .unwrap_or(80)
                .max(80)
                .min(width.max(0));
            let preferred = if depth == 1 {
                anchor.left
            } else {
                anchor.right
            };
            let x = if preferred + w <= width {
                preferred
            } else if depth > 1 {
                anchor.left - w
            } else {
                width - w
            }
            .max(0);
            let y = if depth == 1 && !ui.popup {
                BAR
            } else {
                anchor.top
            };
            let scroll = ui.levels[depth].scroll.min(items.len());
            for (visible, (index, item)) in items
                .iter()
                .enumerate()
                .skip(scroll)
                .take(MAX_VISIBLE_ROWS)
                .enumerate()
            {
                cells.push(Cell {
                    rect: Rect::new(
                        x,
                        y + visible as i32 * ROW,
                        x + w,
                        y + (visible as i32 + 1) * ROW,
                    ),
                    item: item.clone(),
                    bar: false,
                    depth,
                    index,
                });
            }
        }
    }
    cells
}
fn inside(r: &Rect, p: (i32, i32)) -> bool {
    p.0 >= r.left && p.0 < r.right && p.1 >= r.top && p.1 < r.bottom
}

pub(super) fn compose<H: Host>(s: &ProcessState<'_, H>, hwnd: u64, client: Bitmap) -> Bitmap {
    let root = attached(s, hwnd);
    if root == 0 {
        return client;
    }
    let ui = s
        .menu_ui
        .lock()
        .expect("menu ui mutex")
        .get(&hwnd)
        .cloned()
        .unwrap_or_default();
    let cells = layout(
        &s.menus.lock().expect("menus mutex"),
        root,
        &ui,
        client.width() as i32,
    );
    let frame_height = client.height() + if ui.popup { 0 } else { BAR as u32 };
    let mut frame = Bitmap::new(client.width(), frame_height, 0xfff0f0f0);
    let clip = frame.bounds();
    for y in 0..client.height() as i32 {
        for x in 0..client.width() as i32 {
            frame.set_pixel(
                x,
                y + if ui.popup { 0 } else { BAR },
                &clip,
                client.pixel(x, y).unwrap(),
            );
        }
    }
    for cell in cells {
        let selected = ui
            .levels
            .get(cell.depth)
            .is_some_and(|l| l.selected == Some(cell.index))
            && enabled(&cell.item);
        frame.fill(
            &cell.rect,
            &clip,
            if selected { 0xff0078d7 } else { 0xfff0f0f0 },
        );
        if cell.item.separator {
            let line = Rect::new(
                cell.rect.left + 4,
                cell.rect.top + ROW / 2,
                cell.rect.right - 4,
                cell.rect.top + ROW / 2 + 1,
            );
            frame.fill(&line, &clip, 0xffa0a0a0);
            continue;
        }
        let fg = if cell.item.disabled != 0 {
            0xff6d6d6d
        } else if selected {
            0xffffffff
        } else {
            0xff000000
        };
        let inset = if cell.bar { 10 } else { 22 };
        let text_clip = cell.rect.intersect(&clip);
        frame.text(
            cell.rect.left + inset,
            cell.rect.top + 3,
            &label(&cell.item.text),
            &text_clip,
            fg,
            None,
        );
        if !cell.bar && cell.item.checked {
            frame.text(
                cell.rect.left + 4,
                cell.rect.top + 3,
                "*",
                &text_clip,
                fg,
                None,
            );
        }
        if !cell.bar && cell.item.submenu.is_some() {
            frame.text(
                cell.rect.right - 12,
                cell.rect.top + 3,
                ">",
                &text_clip,
                fg,
                None,
            );
        }
    }
    frame
}

pub(super) fn host_event<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    event: &DisplayEvent,
) -> Result<bool, u64> {
    let root = attached(s, hwnd);
    let trace = trace_enabled(s);
    if trace
        && matches!(
            event,
            DisplayEvent::PointerButton { .. } | DisplayEvent::Key { .. }
        )
    {
        let description = match event {
            DisplayEvent::PointerButton { button, pressed } => {
                format!("button {button:?} pressed={pressed}")
            }
            DisplayEvent::Key { key, pressed, .. } => {
                format!("key {key:?} pressed={pressed}")
            }
            _ => unreachable!("filtered menu event"),
        };
        eprintln!("MENU-EVENT hwnd={hwnd:#x} root={root:#x} {description}");
    }
    if root == 0 {
        return Ok(false);
    }
    let (origin, width, capture) = {
        let ws = s.windows.lock().expect("windows mutex");
        (
            ws.client_origin(hwnd).unwrap_or_default(),
            ws.client_rect(hwnd).map_or(0, |r| r.width()),
            ws.input.capture,
        )
    };
    if capture != 0 {
        return Ok(false);
    }
    let mut states = s.menu_ui.lock().expect("menu ui mutex");
    let ui = states.entry(hwnd).or_default();
    let before = ui.levels.clone();
    let mut redraw = false;
    let mut command = None;
    ui.validate(&s.menus.lock().expect("menus mutex"), root);
    let consumed = match event {
        DisplayEvent::PointerMoved { x, y } => {
            ui.point = (*x, *y);
            s.windows.lock().expect("windows mutex").input.cursor =
                (origin.0 + x, origin.1 + y - if ui.popup { 0 } else { BAR });
            let active = !ui.levels.is_empty();
            if active {
                let menus = s.menus.lock().expect("menus mutex");
                let cells = layout(&menus, root, ui, width);
                if let Some(cell) = cells.iter().rev().find(|c| inside(&c.rect, ui.point)) {
                    let changed = ui
                        .levels
                        .get(cell.depth)
                        .is_none_or(|l| l.selected != Some(cell.index));
                    if changed {
                        ui.levels.truncate(cell.depth + 1);
                        if let Some(level) = ui.levels.last_mut() {
                            level.selected = Some(cell.index);
                        }
                        if enabled(&cell.item) && cell.item.submenu.is_some() {
                            ui.choose(&menus, false);
                        }
                    }
                }
            }
            redraw = active;
            if ui.popup {
                active
            } else {
                *y < BAR || active
            }
        }
        DisplayEvent::PointerButton {
            button: PointerButton::Left,
            pressed,
        } => {
            s.windows
                .lock()
                .expect("windows mutex")
                .input
                .set_key(1, *pressed);
            if !pressed && ui.consume_release {
                ui.consume_release = false;
                true
            } else if *pressed {
                let menus = s.menus.lock().expect("menus mutex");
                let cells = layout(&menus, root, ui, width);
                let hit = cells.iter().rev().find(|c| inside(&c.rect, ui.point));
                let handled = hit.is_some() || !ui.levels.is_empty();
                if trace {
                    let target = hit.map(|cell| {
                        (
                            cell.depth,
                            cell.index,
                            enabled(&cell.item),
                            cell.item.command,
                            cell.item.submenu.is_some(),
                        )
                    });
                    eprintln!(
                        "MENU-CLICK hwnd={hwnd:#x} popup={} point=({},{}) levels={} hit={target:?} handled={handled}",
                        ui.popup,
                        ui.point.0,
                        ui.point.1,
                        ui.levels.len(),
                    );
                }
                if let Some(cell) = hit {
                    if enabled(&cell.item) {
                        if ui.levels.is_empty() {
                            ui.activate(&menus, root);
                        }
                        ui.levels.truncate(cell.depth + 1);
                        ui.levels.last_mut().unwrap().selected = Some(cell.index);
                        command = ui.choose(&menus, false);
                    }
                } else {
                    ui.levels.clear();
                }
                ui.consume_release = handled;
                redraw = handled;
                handled
            } else {
                ui.point.1 < BAR || !ui.levels.is_empty()
            }
        }
        DisplayEvent::Key { key, pressed, .. } => {
            let alt = s.windows.lock().expect("windows mutex").input.is_down(0x12);
            // Alt and a letter that a control of this dialog has as its
            // mnemonic is the dialog's, not the menu's: it goes on as an
            // ordinary key, to the dialog's loop (`dialog::wants_mnemonic`).
            let dialogs = matches!(*key, Key::Letter(c) if alt
                && ui.levels.is_empty()
                && super::dialog::wants_mnemonic(s, hwnd, c));
            if dialogs {
                ui.alt_pending = false; // the Alt key is not going to open the menu on its own
                false
            } else {
                let (handled, selected) = ui.key(
                    &s.menus.lock().expect("menus mutex"),
                    root,
                    *key,
                    *pressed,
                    alt,
                );
                if handled {
                    s.windows
                        .lock()
                        .expect("windows mutex")
                        .input
                        .set_key(super::input::vk_of(*key), *pressed);
                }
                command = selected;
                redraw = handled;
                handled
            }
        }
        DisplayEvent::Wheel { delta } if !ui.levels.is_empty() => {
            let menus = s.menus.lock().expect("menus mutex");
            if let Some(level) = ui.levels.last_mut() {
                let count = menus.get(level.menu).map_or(0, <[_]>::len);
                let max_scroll = count.saturating_sub(MAX_VISIBLE_ROWS);
                let amount = (i32::from(*delta) / 120).clamp(-8, 8);
                level.scroll = (level.scroll as i32 - amount).clamp(0, max_scroll as i32) as usize;
                redraw = amount != 0;
            }
            redraw
        }
        DisplayEvent::Focus { focused: false } => {
            redraw = !ui.levels.is_empty();
            ui.levels.clear();
            ui.alt_pending = false;
            let mut ws = s.windows.lock().expect("windows mutex");
            for key in ui.swallowed.drain() {
                ws.input.set_key(super::input::vk_of(key), false);
            }
            ws.input.set_key(0x12, false);
            false
        }
        _ => false,
    };
    let after = ui.levels.clone();
    let menu_char = ui.menu_char.take();
    drop(states);
    transitions(s, hwnd, root, &before, &after)?;
    if let Some((menu, character)) = menu_char {
        // WM_MENUCHAR returns MAKELRESULT(MNC_*, item-index). The callback is
        // deliberately outside all runtime locks so it may mutate menus.
        let result =
            super::window::send_notice(s, hwnd, 0x120, u64::from(character) | 0x4000_0000, menu)?;
        let action = result as u16;
        let index = (result >> 16) as usize;
        let mut states = s.menu_ui.lock().expect("menu ui mutex");
        if let Some(ui) = states.get_mut(&hwnd) {
            let menus = s.menus.lock().expect("menus mutex");
            if let Some(level) = ui.levels.iter_mut().find(|level| level.menu == menu) {
                if action == 3 {
                    // MNC_SELECT
                    if menus
                        .get(menu)
                        .is_some_and(|items| index < items.len() && enabled(&items[index]))
                    {
                        level.selected = Some(index);
                    }
                } else if action == 2 {
                    // MNC_EXECUTE
                    if menus
                        .get(menu)
                        .is_some_and(|items| index < items.len() && enabled(&items[index]))
                    {
                        level.selected = Some(index);
                        command = ui.choose(&menus, true);
                    }
                } else if action == 1 {
                    // MNC_CLOSE
                    ui.levels.clear();
                }
            }
        }
        let final_levels = states
            .get(&hwnd)
            .map_or_else(Vec::new, |ui| ui.levels.clone());
        drop(states);
        transitions(s, hwnd, root, &after, &final_levels)?;
        redraw = true;
    }
    if redraw {
        paint::invalidate_presentation(s, hwnd);
        paint::present(s, hwnd);
    }
    let selected_command = command;
    if let Some(command) = selected_command {
        if s.tracked_menus
            .lock()
            .expect("tracked menus mutex")
            .contains_key(&hwnd)
        {
            s.tracked_results
                .lock()
                .expect("tracked results mutex")
                .insert(hwnd, Some(command));
        }
    }
    if let Some(command) = selected_command {
        let allowed = {
            let menus = s.menus.lock().expect("menus mutex");
            let item = menus
                .locate(root, command, false)
                .and_then(|(h, i)| menus.get(h)?.get(i));
            item.is_some_and(enabled)
        };
        if trace {
            eprintln!(
                "MENU-COMMAND hwnd={hwnd:#x} root={root:#x} id={command:#x} allowed={allowed} attached={:#x}",
                attached(s, hwnd),
            );
        }
        if attached(s, hwnd) == root && allowed {
            super::window::send_notice(s, hwnd, 0x111, u64::from(command & 0xffff), 0)?;
        }
    }
    // TrackPopupMenu borrows the supplied menu for the duration of the
    // interaction. Once the path closes, stop routing host input through it;
    // attached menu bars remain rooted by the window itself.
    let tracked_done = s
        .menu_ui
        .lock()
        .expect("menu ui mutex")
        .get(&hwnd)
        .is_none_or(|ui| ui.levels.is_empty());
    if tracked_done {
        let tracked = s
            .tracked_menus
            .lock()
            .expect("tracked menus mutex")
            .contains_key(&hwnd);
        if tracked && selected_command.is_none() {
            s.tracked_results
                .lock()
                .expect("tracked results mutex")
                .insert(hwnd, None);
        }
        s.tracked_menus
            .lock()
            .expect("tracked menus mutex")
            .remove(&hwnd);
    }
    Ok(consumed)
}

// No runtime locks are held while a procedure runs. Recheck the current
// attachment and path after callbacks, which may mutate or destroy either.
fn transitions<H: Host>(
    s: &ProcessState<'_, H>,
    hwnd: u64,
    root: u64,
    before: &[Level],
    after: &[Level],
) -> Result<(), u64> {
    use super::window::send_notice;
    let common = before
        .iter()
        .zip(after)
        .take_while(|(a, b)| a.menu == b.menu)
        .count();
    if before.is_empty() && !after.is_empty() {
        send_notice(s, hwnd, 0x211, 0, 0)?; // WM_ENTERMENULOOP (menu bar)
        if attached(s, hwnd) != root {
            return Ok(());
        }
        send_notice(s, hwnd, 0x116, root, 0)?; // WM_INITMENU
    }
    for level in before.iter().skip(common.max(1)).rev() {
        send_notice(s, hwnd, 0x125, level.menu, 0)?;
    }
    for depth in common.max(1)..after.len() {
        if attached(s, hwnd) != root {
            return Ok(());
        }
        let present = {
            let menus = s.menus.lock().expect("menus mutex");
            menus.get(after[depth].menu).is_some()
        };
        if present {
            send_notice(
                s,
                hwnd,
                0x117,
                after[depth].menu,
                after[depth - 1].selected.unwrap_or(0) as u64,
            )?;
        }
    }
    if attached(s, hwnd) != root {
        return Ok(());
    }
    let current = {
        let mut states = s.menu_ui.lock().expect("menu ui mutex");
        let menus = s.menus.lock().expect("menus mutex");
        if let Some(ui) = states.get_mut(&hwnd) {
            ui.validate(&menus, root);
            ui.levels.clone()
        } else {
            Vec::new()
        }
    };
    if !before.is_empty() && current.is_empty() {
        send_notice(s, hwnd, 0x11f, 0xffff0000, 0)?; // WM_MENUSELECT: closed
        send_notice(s, hwnd, 0x212, 0, 0)?; // WM_EXITMENULOOP
    } else if before != current {
        let selection = {
            let menus = s.menus.lock().expect("menus mutex");
            current.last().and_then(|l| {
                let index = l.selected?;
                let item = menus.get(l.menu)?.get(index)?;
                let flags = item.disabled
                    | if item.checked { 8 } else { 0 }
                    | if item.separator { 0x800 } else { 0 }
                    | if item.submenu.is_some() { 0x10 } else { 0 }
                    | 0x80;
                Some((
                    l.menu,
                    if item.submenu.is_some() {
                        index as u32
                    } else {
                        item.command
                    },
                    flags,
                ))
            })
        };
        if let Some((menu, id, flags)) = selection {
            send_notice(
                s,
                hwnd,
                0x11f,
                u64::from(id & 0xffff) | (u64::from(flags) << 16),
                menu,
            )?;
        }
    }
    Ok(())
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for function in ["SetMenu", "GetMenu", "DrawMenuBar"] {
        let s = state.clone();
        registry.register(
            if function == "SetMenu" {
                MENU_ATTACH
            } else if function == "DrawMenuBar" {
                MENU_DRAW
            } else {
                "MENU.QUERY"
            },
            Evidence::Documented,
            &["user32.dll"],
            function,
            if function == "SetMenu" { 2 } else { 1 },
            move |call| {
                let hwnd = call.u64(0);
                let new_menu = if function == "SetMenu" {
                    call.u64(1)
                } else {
                    0
                };
                if function == "SetMenu"
                    && new_menu != 0
                    && s.menus.lock().expect("menus mutex").get(new_menu).is_none()
                {
                    return fail(&s, call, 0, 1401);
                }
                let mut ws = s.windows.lock().expect("windows mutex");
                let Some(w) = ws.window_mut(hwnd) else {
                    return fail(&s, call, 0, 1400);
                };
                if w.style & tequila_window::metrics::WS_CHILD != 0 {
                    return fail(&s, call, 0, 87);
                }
                if function == "GetMenu" {
                    return call.set_return_u64(w.id);
                }
                if function == "SetMenu" {
                    w.id = new_menu;
                }
                let size = ws.client_rect(hwnd).unwrap();
                ws.invalidate(hwnd, None, true, true);
                drop(ws);
                if function == "SetMenu" {
                    s.menu_ui.lock().expect("menu ui mutex").remove(&hwnd);
                    paint::resize_surface(
                        &s,
                        hwnd,
                        size.width() as u32,
                        size.height() as u32,
                        false,
                    );
                    place::notify(
                        &s,
                        hwnd,
                        place::WM_SIZE,
                        0,
                        u64::from(size.width() as u16) | (u64::from(size.height() as u16) << 16),
                    );
                }
                paint::invalidate_presentation(&s, hwnd);
                paint::present(&s, hwnd);
                call.set_return_u64(1);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Menus, u64, u64, u64) {
        let mut m = Menus::default();
        let root = m.create();
        let popup = m.create();
        let child = m.create();
        m.insert(
            child,
            0,
            MenuItem {
                command: 7,
                text: "&Run".into(),
                ..Default::default()
            },
        );
        m.insert(
            popup,
            0,
            MenuItem {
                disabled: 1,
                text: "Disabled".into(),
                ..Default::default()
            },
        );
        m.insert(
            popup,
            1,
            MenuItem {
                separator: true,
                ..Default::default()
            },
        );
        m.insert(
            popup,
            2,
            MenuItem {
                submenu: Some(child),
                text: "&Nested".into(),
                ..Default::default()
            },
        );
        m.insert(
            root,
            0,
            MenuItem {
                submenu: Some(popup),
                text: "&File".into(),
                ..Default::default()
            },
        );
        m.insert(
            root,
            1,
            MenuItem {
                command: 9,
                text: "&Direct".into(),
                ..Default::default()
            },
        );
        (m, root, popup, child)
    }
    fn press(ui: &mut Interaction, m: &Menus, root: u64, k: Key) -> Option<u32> {
        let (handled, command) = ui.key(m, root, k, true, false);
        assert!(handled);
        assert!(ui.key(m, root, k, false, false).0);
        command
    }
    #[test]
    fn navigation_does_not_dispatch_direct_bar_commands_or_leak_releases() {
        let (m, root, _, _) = fixture();
        let mut ui = Interaction::default();
        assert_eq!(press(&mut ui, &m, root, Key::Function(10)), None);
        press(&mut ui, &m, root, Key::Right);
        assert_eq!(press(&mut ui, &m, root, Key::Down), None);
        assert_eq!(ui.levels.len(), 1);
        assert_eq!(press(&mut ui, &m, root, Key::Enter), Some(9));
        assert!(ui.levels.is_empty());
        ui.key(&m, root, Key::Function(10), true, false);
        ui.key(&m, root, Key::Function(10), true, false);
        assert_eq!(ui.levels.len(), 1, "repeat must not toggle activation");
    }
    #[test]
    fn cascade_preserves_parent_and_rejects_removed_submenus() {
        let (mut m, root, popup, child) = fixture();
        let mut ui = Interaction::default();
        for k in [Key::Function(10), Key::Down, Key::Right] {
            press(&mut ui, &m, root, k);
        }
        assert_eq!(ui.levels.len(), 3);
        let cells = layout(&m, root, &ui, 160);
        assert!(cells.iter().any(|c| c.depth == 1));
        let nested = cells.iter().find(|c| c.depth == 2).unwrap();
        assert!(
            nested.rect.left >= 0 && nested.rect.right <= 160,
            "cascade fits at right edge"
        );
        press(&mut ui, &m, root, Key::Escape);
        assert_eq!(ui.levels.len(), 2);
        press(&mut ui, &m, root, Key::Right);
        assert!(m.remove(popup, 2, false));
        assert!(m.get(child).is_some());
        assert_eq!(press(&mut ui, &m, root, Key::Enter), None);
        assert_eq!(ui.levels.len(), 2, "detached submenu cannot dispatch");
    }
    #[test]
    fn alt_mnemonics_and_escaped_ampersands() {
        let (m, root, _, _) = fixture();
        let mut ui = Interaction::default();
        assert_eq!(mnemonic("Save && close"), None);
        assert_eq!(label("Save && close"), "Save & close");
        assert!(ui.key(&m, root, Key::Alt, true, false).0);
        assert!(ui.key(&m, root, Key::Letter('f'), true, true).0);
        ui.key(&m, root, Key::Letter('f'), false, true);
        ui.key(&m, root, Key::Alt, false, true);
        assert_eq!(
            ui.levels.len(),
            2,
            "releasing Alt does not close a mnemonic-opened menu"
        );
        press(&mut ui, &m, root, Key::Letter('n'));
        assert_eq!(press(&mut ui, &m, root, Key::Letter('r')), Some(7));
    }

    #[test]
    fn unknown_mnemonic_is_deferred_to_wm_menuchar() {
        let (m, root, _, _) = fixture();
        let mut ui = Interaction::default();
        assert_eq!(press(&mut ui, &m, root, Key::Function(10)), None);
        assert!(ui.key(&m, root, Key::Letter('z'), true, false).0);
        assert_eq!(ui.menu_char, Some((root, 'z' as u16)));
    }

    #[test]
    fn long_popup_scrolls_and_keeps_keyboard_selection_visible() {
        let mut menus = Menus::default();
        let root = menus.create();
        let popup = menus.create();
        for command in 0..20 {
            assert!(menus.insert(
                popup,
                command as usize,
                MenuItem {
                    command: command + 1,
                    text: format!("Item {command}"),
                    ..Default::default()
                }
            ));
        }
        assert!(menus.insert(
            root,
            0,
            MenuItem {
                submenu: Some(popup),
                text: "Items".into(),
                ..Default::default()
            }
        ));
        let mut ui = Interaction::default();
        ui.activate(&menus, root);
        ui.open(&menus);
        for _ in 0..15 {
            ui.step(&menus, 1);
        }
        let level = ui.levels.last().unwrap();
        assert_eq!(level.selected, Some(15));
        assert_eq!(level.scroll, 8);
        let cells = layout(&menus, root, &ui, 300);
        let visible: Vec<usize> = cells
            .iter()
            .filter(|c| c.depth == 1)
            .map(|c| c.index)
            .collect();
        assert_eq!(visible, (8..16).collect::<Vec<_>>());
        assert!(cells
            .iter()
            .all(|c| c.rect.bottom <= BAR + ROW * MAX_VISIBLE_ROWS as i32));
    }
}
