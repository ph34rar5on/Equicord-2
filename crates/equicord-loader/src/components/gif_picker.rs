use std::{
    collections::hash_map::DefaultHasher,
    ffi::c_void,
    hash::{Hash, Hasher},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    time::Duration,
};

use serde_json::{Value, json};

use crate::components::gpui::{self, Div, Gpui, interned_placeholder};
use crate::plugin_api::extensions::{self, ExtensionEntry};

pub(super) const SLOT: &str = "gif_picker";
const INPUT: &str = "gif-providers-query";
const SCROLL: &str = "gif-providers-results";
const HOME_SCROLL: &str = "gif-providers-home";
const HEIGHT: f32 = 360.0;
pub(super) const GAP: f32 = 8.0;
const COLUMN_FRACTION: f32 = 0.49;
/// The width GIF columns aim for once a gallery's width is measured.
const COLUMN_WIDTH: f32 = 200.0;
/// The column width tiles are sized for before then.
const TILE_REFERENCE_WIDTH: f32 = 228.0;
/// The height of the front page's tiles.
const TILE_HEIGHT: f32 = 88.0;
const TEXT: [f32; 4] = [0.0, 0.0, 0.98, 1.0];
const MUTED: [f32; 4] = [0.0, 0.0, 0.73, 1.0];
const FIELD: [f32; 4] = [0.0, 0.0, 1.0, 0.08];
const SEARCH_FIELD: [f32; 4] = [0.66, 0.06, 0.13, 1.0];
const MENU: [f32; 4] = [0.66, 0.06, 0.20, 1.0];
const BORDER: [f32; 4] = [0.66, 0.06, 0.34, 1.0];
const BLURPLE: [f32; 4] = [0.6526, 0.8556, 0.6471, 1.0];
const PROVIDERS: [(&str, &str); 3] = [("tenor", "Tenor"), ("giphy", "Giphy"), ("klipy", "Klipy")];

static DRAFT: Mutex<String> = Mutex::new(String::new());
static VIEW: AtomicU64 = AtomicU64::new(0);
static SCROLL_REQUEST: AtomicU64 = AtomicU64::new(u64::MAX);
static TRACE_DRAW: AtomicBool = AtomicBool::new(false);
static TRACED_SCROLL: Mutex<Option<(u64, usize, i32)>> = Mutex::new(None);
static PROVIDERS_OPEN: AtomicBool = AtomicBool::new(false);
static NATIVE_FAVORITES: AtomicBool = AtomicBool::new(false);
static SELECT_FAVORITES: AtomicBool = AtomicBool::new(false);
static MODE_OFFSET: AtomicUsize = AtomicUsize::new(0);
/// Whether the last GIF view drawn was GifTab, which has no favourites mode to switch to.
static DRAWING_TAB: AtomicBool = AtomicBool::new(false);
/// The result under the pointer, counted from one, for its favourite star.
static HOVERED: AtomicU64 = AtomicU64::new(0);
/// How many columns the collection tiles were last laid out in, for the folder pointer.
static FOLDER_COLUMNS: AtomicUsize = AtomicUsize::new(2);

fn current() -> Option<ExtensionEntry> {
    extensions::visible_for_slot(SLOT)
        .into_iter()
        .find(|entry| entry.owner != "GifCollections")
}

pub(crate) fn redraw() {
    if VIEW.load(Relaxed) != 0 {
        let _ = crate::plugin_api::notifications::on_app(redraw_on_app);
    }
}

fn redraw_on_app(app: *mut c_void) {
    Gpui::notify_view(app, VIEW.load(Relaxed));
}

fn dispatch(entry: &ExtensionEntry, action: &str, value: Option<&str>) {
    let channel = extensions::live_context().channel_id;
    let mut payload = json!({
        "slot": SLOT,
        "owner": entry.owner,
        "id": entry.id,
        "action": action,
        "value": value,
        "channelId": channel.to_string(),
    });
    if action == "pick" {
        extensions::add_click_modifiers(&mut payload);
    }
    crate::bridge::dispatch_event("equicord:extension-action", payload);
}

fn edit_query(_: &'static str, value: &str) {
    if let Some(entry) = current() {
        set_draft(value);
        dispatch(&entry, "query", Some(value));
    }
}

fn set_draft(value: &str) {
    value.clone_into(&mut DRAFT.lock().unwrap_or_else(|error| error.into_inner()));
}

fn close_providers(app: *mut c_void) {
    PROVIDERS_OPEN.store(false, Relaxed);
    redraw_on_app(app);
}

fn click(action: &str, app: *mut c_void) {
    match action {
        "collections" => {
            if let Some(entry) = extensions::visible_for_slot(SLOT)
                .into_iter()
                .find(|entry| entry.owner == "GifCollections")
            {
                dispatch(&entry, action, None);
            }
        }
        id if id.starts_with("folder:") => super::expression_picker::open_collection(id, app),
        "providers" => {
            PROVIDERS_OPEN.fetch_xor(true, Relaxed);
        }
        "favorites" if DRAWING_TAB.load(Relaxed) => {
            // GifTab has no favourites mode, so the provider lists them as results.
            PROVIDERS_OPEN.store(false, Relaxed);
            set_draft("");
            if let Some(entry) = current() {
                dispatch(&entry, action, None);
            }
        }
        "favorites" | "browse" => {
            NATIVE_FAVORITES.store(action == "favorites", Relaxed);
            SELECT_FAVORITES.store(action == "favorites", Relaxed);
            PROVIDERS_OPEN.store(false, Relaxed);
        }
        _ => {
            if let Some(entry) = current() {
                if let Some(id) = action.strip_prefix("pick:") {
                    dispatch(&entry, "pick", Some(id));
                    if entry.meta["closeOnPick"] == true {
                        super::expression_picker::close_picker();
                    }
                } else if let Some(id) = action.strip_prefix("star:") {
                    dispatch(&entry, "star", Some(id));
                } else if action.starts_with("provider:") {
                    dispatch(&entry, action, None);
                } else {
                    let term = if let Some(index) = action
                        .strip_prefix("category:")
                        .and_then(|value| value.parse::<usize>().ok())
                    {
                        entry.meta["categories"][index]["name"].as_str()
                    } else if let Some(index) = action
                        .strip_prefix("suggestion:")
                        .and_then(|value| value.parse::<usize>().ok())
                    {
                        entry.meta["suggestions"][index].as_str()
                    } else if matches!(action, "home" | "trending" | "clear") {
                        Some("")
                    } else {
                        None
                    };
                    if let Some(term) = term {
                        set_draft(term);
                    }
                    dispatch(&entry, action, term);
                }
            }
        }
    }
    redraw_on_app(app);
}

fn star(action: &str) {
    click(action, gpui::click_app());
}

fn button(g: &Gpui, label: Div, action: &str, background: [f32; 4]) -> Div {
    let row = g.style(g.flex(g.div()), |s| {
        s.px::<1>(s.layout.size + 8, 32.0);
        s.px::<1>(s.layout.padding + 8, 8.0);
        s.px::<1>(s.layout.padding + 24, 8.0);
        s.px::<4>(s.layout.corner_radii, 6.0);
        s.px::<2>(s.layout.gap, 5.0);
        s.put(s.layout.align_items, 4u8);
        s.flex_shrink(0.0);
        s.background(background);
    });
    let row = g.child(g.hover_background(row, [0.0, 0.0, 1.0, 0.14]), label);
    g.attach_left_click_owned(row, action, click)
}

fn source(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|url| url.starts_with("https://") && url.len() <= 4096)
}

/// A tile showing `src`, with `label` centred over it, or as a badge in the corner when `badge` is set. Clicking it
/// runs `action`, except on folders and the new collection tile, which handle their own pointer.
fn tile(g: &Gpui, label: Option<Div>, src: Option<&str>, height: f32, action: &str, badge: bool) -> Div {
    let tile = tile_face(g, label, src, height, action, badge);
    if action.starts_with("folder:") || action == "create" {
        return tile;
    }
    g.attach_left_click_owned(tile, action, click)
}

fn tile_face(g: &Gpui, label: Option<Div>, src: Option<&str>, height: f32, action: &str, badge: bool) -> Div {
    let tile = g.style(g.div(), |s| {
        s.width(COLUMN_FRACTION);
        s.px::<1>(s.layout.size + 8, height);
        s.px::<4>(s.layout.corner_radii, 5.0);
        s.put(s.layout.overflow, [2u8; 2]);
        s.flex_shrink(0.0);
        s.background(FIELD);
    });
    let mut tile = g.hover_background(tile, [0.0, 0.0, 1.0, 0.14]);
    if let Some(src) = src {
        let mut hasher = DefaultHasher::new();
        ("equicord/gif-providers", action, src).hash(&mut hasher);
        tile = g.child(tile, g.animated_cover_fill_width(src, height, 5.0, hasher.finish()));
    }
    let Some(label) = label else { return tile };
    let label = g.style(g.child(g.flex(g.div()), label), |s| {
        s.put(s.layout.position, 1u8);
        s.put(s.layout.align_items, 4u8);
        s.put(s.layout.justify_content, 4u8);
        if badge {
            s.px::<1>(s.layout.inset, height - 23.0);
            s.px::<1>(s.layout.inset + 24, 6.0);
            s.px::<1>(s.layout.size + 8, 17.0);
            s.px::<1>(s.layout.padding + 8, 6.0);
            s.px::<1>(s.layout.padding + 24, 6.0);
            s.px::<4>(s.layout.corner_radii, 9.0);
            s.background(BLURPLE);
        } else {
            s.width(1.0);
            s.px::<1>(s.layout.size + 8, height);
            s.px::<1>(s.layout.inset, 0.0);
            s.px::<1>(s.layout.inset + 24, 0.0);
            s.background(if action == "favorites" {
                [BLURPLE[0], BLURPLE[1], BLURPLE[2], 0.64]
            } else if src.is_some() {
                [0.0, 0.0, 0.0, 0.48]
            } else {
                FIELD
            });
        }
    });
    g.child(tile, label)
}

#[derive(Default)]
struct FolderGesture {
    press: Option<(usize, std::time::Instant)>,
    menu: Option<usize>,
    target: Option<usize>,
    actions: Vec<String>,
}

thread_local! {
    static GESTURE: std::cell::RefCell<FolderGesture> = std::cell::RefCell::default();
}

pub(super) fn close_folder_menu() {
    GESTURE.set(FolderGesture::default());
}

fn folder_pointer(kind: &str, x: f32, y: f32) {
    let count = GESTURE.with_borrow(|state| state.actions.len());
    let columns = FOLDER_COLUMNS.load(Relaxed).max(1);
    let row = y * (count + 1).div_ceil(columns) as f32;
    let column = ((x * columns as f32) as usize).min(columns - 1);
    folder_event(row.floor() as usize * columns + column, kind, x, row.fract());
}

fn folder_event(index: usize, kind: &str, _: f32, y: f32) {
    let action = GESTURE.with_borrow_mut(|state| {
        let count = state.actions.len();
        if kind == "down" {
            state.press = Some((index, std::time::Instant::now()));
            state.target = None;
            if state.menu != Some(index) {
                state.menu = None;
            }
            return Some("hold".to_owned());
        }
        let (from, start) = state.press?;
        if kind == "drag" {
            if start.elapsed().as_millis() >= 350 && from < count && index < count && state.target != Some(index) {
                state.target = Some(index);
                return Some(String::new());
            }
            return None;
        }
        if kind != "up" {
            return None;
        }
        state.press = None;
        state.target = None;
        if index == count && from == count {
            return Some("create".to_owned());
        }
        let key = state.actions.get(from)?;
        if state.menu.take() == Some(index) && from == index {
            let verb = if y < 0.5 { "edit" } else { "delete" };
            return Some(format!("{verb}-{key}"));
        }
        if start.elapsed().as_millis() >= 350 {
            if index != from && index < count {
                return Some(format!("move-{key}:{index}"));
            }
            state.menu = Some(from);
            return Some(String::new());
        }
        (from == index).then(|| key.clone())
    });
    if let Some(id) = action {
        if id.starts_with("folder:") {
            super::expression_picker::open_collection(&id, gpui::click_app());
        } else if !id.is_empty() {
            super::expression_picker::collection_action(&id);
        }
        super::expression_picker::refresh_folders();
    }
}

type FolderState = (Option<usize>, Option<(usize, usize)>);

fn folder_state(folders: &[Value]) -> FolderState {
    GESTURE.with_borrow_mut(|state| {
        let actions: Vec<_> = folders
            .iter()
            .filter_map(|f| f["action"].as_str().map(str::to_owned))
            .collect();
        if state.actions != actions {
            *state = FolderGesture {
                actions,
                ..Default::default()
            };
        }
        if let Some((from, start)) = state.press
            && start.elapsed().as_millis() >= 350
        {
            if let Some(to) = state.target
                && to != from
            {
                return (None, Some((from, to)));
            }
            return (Some(from), None);
        }
        (state.menu, None)
    })
}

fn folder_tile(
    g: &Gpui,
    folder: &Value,
    index: usize,
    menu: Option<usize>,
    drag: Option<(usize, usize)>,
    height: f32,
) -> Div {
    let (Some(name), Some(action)) = (folder["name"].as_str(), folder["action"].as_str()) else {
        return g.div();
    };
    let label = g.text(name, 16.0, 600.0, TEXT);
    let src =
        source(&folder["src"]).or_else(|| source(&folder["video"]).and_then(super::expression_picker::video_preview));
    let item = if menu == Some(index) {
        let mut menu = g.style(g.stack(4.0), |s| {
            s.width(COLUMN_FRACTION);
            s.px::<1>(s.layout.size + 8, height);
            s.px::<4>(s.layout.padding, 8.0);
            s.px::<4>(s.layout.corner_radii, 6.0);
            s.background(FIELD);
        });
        for (label, ink) in [("Edit", TEXT), ("Delete", [0.99, 0.9, 0.72, 1.0])] {
            let choice = g.style(g.flex(g.div()), |s| {
                s.flex_grow(1.0);
                s.put(s.layout.align_items, 4u8);
                s.px::<1>(s.layout.padding + 24, 8.0);
                s.px::<4>(s.layout.corner_radii, 4.0);
            });
            menu = g.child(
                menu,
                g.child(g.hover_background(choice, FIELD), g.text(label, 15.0, 500.0, ink)),
            );
        }
        menu
    } else {
        tile(
            g,
            Some(label),
            src,
            height,
            action,
            drag.is_some_and(|(_, to)| to == index),
        )
    };
    g.attach_right_click_owned(item, &format!("manage-{action}"), |id, _| {
        super::expression_picker::collection_action(id);
    })
}

// Only the Windows Mana Favorites tab hosts folder tiles.
#[cfg(windows)]
pub(crate) fn native_folder(g: &Gpui, index: usize) -> Div {
    let Some(entry) = super::expression_picker::gif_collections() else {
        return g.div();
    };
    let Some(folders) = entry.meta["categories"].as_array() else {
        return g.div();
    };
    let (menu, drag) = folder_state(folders);
    let mut ordered: Vec<_> = folders.iter().collect();
    if let Some((from, to)) = drag {
        let item = ordered.remove(from);
        ordered.insert(to, item);
    }
    let item = if let Some(folder) = ordered.get(index) {
        folder_tile(g, folder, index, menu, drag, 110.0)
    } else if folders.is_empty() && index == 0 {
        tile(
            g,
            Some(g.text("+ New collection", 15.0, 600.0, TEXT)),
            None,
            110.0,
            "create",
            false,
        )
    } else {
        return g.div();
    };
    let item = g.style(item, |s| s.width(1.0));
    // GPUI gives each fresh Div a single mouse-up listener slot. Keep the
    // context menu on the tile and the drag/long-press listener on its parent.
    let target = g.style(g.child(g.stack(0.0), item), |s| {
        s.width(1.0);
        s.px::<1>(s.layout.size + 8, 110.0);
    });
    g.attach_tile_pointer(target, index, folder_event)
}

/// A wrapping row of tiles. Measured tiles get set widths and a column gap, the others spread out in two.
fn tile_grid(g: &Gpui, measured: bool) -> Div {
    g.style(g.flex(g.div()), |s| {
        s.width(1.0);
        s.flex_shrink(0.0);
        s.put(s.layout.flex_wrap, 1u8);
        if measured {
            s.px::<2>(s.layout.gap, GAP);
        } else {
            s.put(s.layout.justify_content, 6u8);
            s.px::<1>(s.layout.gap + 8, GAP);
        }
    })
}

/// Gives a tile a measured width in place of its half-row fraction. Rounding down keeps a full row from wrapping.
fn sized(g: &Gpui, tile: Div, width: Option<f32>) -> Div {
    let Some(width) = width else { return tile };
    g.style(tile, |s| s.px::<1>(s.layout.size, (width * 4.0).floor() / 4.0))
}

pub(super) fn collection_grid(g: &Gpui, folders: &[Value], columns: usize, width: Option<f32>) -> Div {
    FOLDER_COLUMNS.store(columns, Relaxed);
    let mut grid = tile_grid(g, width.is_some());
    let (menu, drag) = folder_state(folders);
    let mut ordered: Vec<_> = folders.iter().collect();
    if let Some((from, to)) = drag {
        let folder = ordered.remove(from);
        ordered.insert(to, folder);
    }
    for (index, folder) in ordered.into_iter().enumerate() {
        let item = folder_tile(g, folder, index, menu, drag, TILE_HEIGHT);
        grid = g.child(grid, sized(g, item, width));
    }
    let label = g.text("+ New collection", 15.0, 600.0, TEXT);
    let create = tile(g, Some(label), None, TILE_HEIGHT, "create", false);
    let grid = g.child(grid, sized(g, create, width));
    g.attach_image_pointer(grid, false, folder_pointer)
}

fn home(g: &Gpui, data: &Value) -> Div {
    let (columns, width) = columns(g.scroll_box_width(HOME_SCROLL));
    // Favourites and Trending share the first row, whatever the column count.
    let half = width.map(|width| (width * columns as f32 + GAP * (columns as f32 - 2.0)) / 2.0);
    let mut grid = tile_grid(g, width.is_some());
    let favorites_cover = source(&data["categories"][1]["src"]);
    for (name, action, src) in [
        ("Favorites", "favorites", favorites_cover),
        ("Trending GIFs", "trending", source(&data["trendingPreview"])),
    ] {
        let tile = tile(
            g,
            Some(g.text(name, 12.0, 600.0, TEXT)),
            src,
            TILE_HEIGHT,
            action,
            false,
        );
        grid = g.child(grid, sized(g, tile, half));
    }
    let mut page = g.child(g.stack(GAP), grid);
    if let Some(entry) = super::expression_picker::gif_collections()
        && let Some(folders) = entry.meta["categories"].as_array()
    {
        page = g.child(page, collection_grid(g, folders, columns, width));
        if entry.meta["onlyShowCollections"] == true {
            return page;
        }
    }
    let mut grid = tile_grid(g, width.is_some());
    if let Some(categories) = data["categories"].as_array() {
        for (index, category) in categories.iter().take(50).enumerate() {
            let Some(name) = category["name"].as_str() else {
                continue;
            };
            let label = g.text(name, 12.0, 600.0, TEXT);
            let action = &format!("category:{index}");
            let tile = tile(g, Some(label), source(&category["src"]), TILE_HEIGHT, action, false);
            grid = g.child(grid, sized(g, tile, width));
        }
    }
    g.child(page, grid)
}

#[derive(Clone, Copy)]
pub(super) struct TileSlot {
    pub(super) column: usize,
    pub(super) top: f32,
    pub(super) height: f32,
}

impl TileSlot {
    pub(super) fn near(self, scroll: f32, viewport_height: f32) -> bool {
        self.top + self.height >= scroll - viewport_height && self.top <= scroll + viewport_height * 2.0
    }
}

/// Places each tile in the shortest column, the leftmost on a tie.
pub(super) fn masonry(heights: impl IntoIterator<Item = f32>, columns: usize) -> (Vec<TileSlot>, f32) {
    let mut bottoms = vec![0.0f32; columns.max(1)];
    let slots = heights
        .into_iter()
        .map(|height| {
            let column = (0..bottoms.len()).fold(0, |best, at| if bottoms[at] < bottoms[best] { at } else { best });
            let top = bottoms[column];
            bottoms[column] += height + GAP;
            TileSlot { column, top, height }
        })
        .collect();
    (slots, (bottoms.iter().copied().fold(0.0, f32::max) - GAP).max(0.0))
}

/// How many columns a gallery `width` wide holds, about COLUMN_WIDTH each, and how wide each is. Two of no set width
/// until the width is measured.
pub(super) fn columns(width: Option<f32>) -> (usize, Option<f32>) {
    let Some(width) = width.filter(|&width| width > 0.0) else {
        return (2, None);
    };
    let columns = ((width / COLUMN_WIDTH).round() as usize).clamp(2, 6);
    (columns, Some((width - GAP * (columns - 1) as f32) / columns as f32))
}

fn refresh_results() {
    static REFRESH: OnceLock<Option<mpsc::SyncSender<()>>> = OnceLock::new();
    let tx = REFRESH.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("equicord-gif-preview-refresh".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    std::thread::sleep(Duration::from_millis(50));
                    let _ = rx.try_recv();
                    redraw();
                }
            })
            .ok()?;
        Some(tx)
    });
    if let Some(tx) = tx {
        let _ = tx.try_send(());
    }
}

fn results(g: &Gpui, data: &Value, viewport_height: f32) -> (Div, f32, f32) {
    let items = data["items"].as_array().map(Vec::as_slice).unwrap_or_default();
    let (count, column_width) = columns(g.scroll_box_width(SCROLL));
    let (slots, content_height) = masonry(
        items.iter().map(|item| {
            let width = item["width"].as_f64().unwrap_or(1.0).max(1.0);
            let height = item["height"].as_f64().unwrap_or(1.0).max(1.0);
            (column_width.unwrap_or(TILE_REFERENCE_WIDTH) * (height / width) as f32).clamp(72.0, 360.0)
        }),
        count,
    );
    let scroll = (-g.menu_scroll_offset(SCROLL)).clamp(0.0, (content_height - viewport_height).max(0.0));
    let windowed = g.tracks_scroll_offsets();
    let mut canvas = g.style(g.div(), |s| {
        s.width(1.0);
        s.px::<1>(s.layout.size + 8, content_height);
        s.flex_shrink(0.0);
    });
    let mut mounted = 0;
    for (index, (item, slot)) in items
        .iter()
        .zip(slots)
        .enumerate()
        .filter(|(_, (_, slot))| !windowed || slot.near(scroll, viewport_height))
    {
        let Some(id) = item["id"].as_str() else { continue };
        // Results from a known provider are badged with its name, others, like favourites, are not.
        let badge = PROVIDERS
            .iter()
            .find(|(key, _)| item["provider"] == *key)
            .map(|(_, label)| g.text(label, 10.0, 600.0, TEXT));
        let preview = source(&item["preview"])
            .or_else(|| source(&item["video"]).and_then(super::expression_picker::video_preview));
        let action = format!("pick:{id}");
        let preview = match item["favorite"].as_bool() {
            Some(favorite) => {
                let key = index as u64 + 1;
                let face = tile_face(g, badge, preview, slot.height, &action, true);
                let mut face = g.attach_hover_id(face, key, &HOVERED, |_, _, app| redraw_on_app(app));
                for area in super::expression_picker::pick_areas(g, slot.height, &action, click) {
                    face = g.child(face, area);
                }
                if favorite || HOVERED.load(Relaxed) == key {
                    face = g.child(face, super::expression_picker::favorite_star(g, id, favorite, star));
                }
                face
            }
            None => tile(g, badge, preview, slot.height, &action, true),
        };
        canvas = g.child(
            canvas,
            g.style(preview, |s| {
                s.put(s.layout.position, 1u8);
                s.px::<1>(s.layout.inset, slot.top);
                match column_width {
                    Some(width) => {
                        s.px::<1>(s.layout.size, width);
                        s.px::<1>(s.layout.inset + 24, slot.column as f32 * (width + GAP));
                    }
                    None => {
                        let side = if slot.column == 1 { 8 } else { 24 };
                        s.px::<1>(s.layout.inset + side, 0.0);
                    }
                }
            }),
        );
        mounted += 1;
    }
    if windowed && content_height > viewport_height {
        refresh_results();
    }
    if TRACE_DRAW.load(Relaxed) {
        let state = (
            SCROLL_REQUEST.load(Relaxed),
            mounted,
            (scroll / viewport_height).floor() as i32,
        );
        let mut last = TRACED_SCROLL.lock().unwrap_or_else(|error| error.into_inner());
        if last.replace(state) != Some(state) {
            crate::log(&format!(
                "gif_picker: {} results, {mounted} mounted, offset {scroll:.0}/{:.0}, native scroll {windowed}",
                items.len(),
                (content_height - viewport_height).max(0.0)
            ));
        }
    }
    (canvas, content_height, scroll)
}

fn result_viewport(g: &Gpui, data: &Value, viewport_height: f32) -> Div {
    let (canvas, content_height, scroll) = results(g, data, viewport_height);
    let mut contents = g.child(g.stack(0.0), canvas);
    if let Some(suggestions) = suggestion_row(g, data) {
        contents = g.child(contents, suggestions);
    }
    let viewport = g.scroll_box(SCROLL, Some(viewport_height), None, None, false, contents);
    if content_height <= viewport_height {
        return viewport;
    }
    let track = viewport_height - 4.0;
    let height = (track * viewport_height / content_height).max(24.0);
    let top = 2.0 + scroll / (content_height - viewport_height) * (track - height);
    let thumb = g.style(g.div(), |s| {
        s.put(s.layout.position, 1u8);
        s.px::<1>(s.layout.inset, top);
        s.px::<1>(s.layout.inset + 8, -6.0);
        s.px::<1>(s.layout.size, 3.0);
        s.px::<1>(s.layout.size + 8, height);
        s.px::<4>(s.layout.corner_radii, 2.0);
        s.background([0.0, 0.0, 1.0, 0.24]);
    });
    g.child(g.child(g.div(), viewport), thumb)
}

fn provider_menu(g: &Gpui, chosen: &[(&str, &str)]) -> Div {
    let mut menu = g.style(g.stack(2.0), |s| {
        s.px::<1>(s.layout.size, 104.0);
        s.px::<4>(s.layout.padding, 4.0);
        s.px::<4>(s.layout.corner_radii, 7.0);
        s.background(MENU);
    });
    for (provider, label) in PROVIDERS {
        let selected = chosen.iter().any(|(key, _)| *key == provider);
        let row = g.style(g.flex(g.div()), |s| {
            s.px::<1>(s.layout.size, 86.0);
            s.put(s.layout.justify_content, 6u8);
            s.put(s.layout.align_items, 4u8);
        });
        let row = g.child(row, g.text(label, 12.0, 500.0, TEXT));
        let mark = g.style(g.flex(g.div()), |s| {
            s.px::<2>(s.layout.size, 15.0);
            s.px::<4>(s.layout.corner_radii, 8.0);
            s.put(s.layout.align_items, 4u8);
            s.put(s.layout.justify_content, 4u8);
            s.background(if selected { BLURPLE } else { FIELD });
        });
        let mark = if selected {
            g.child(mark, g.hover_icon("icons/CheckmarkSmall.svg", 11.0, TEXT, TEXT))
        } else {
            mark
        };
        menu = g.child(
            menu,
            button(g, g.child(row, mark), &format!("provider:{provider}"), MENU),
        );
    }
    menu
}

fn content(g: &Gpui, data: &Value, viewport_height: f32) -> Div {
    let chosen: Vec<_> = PROVIDERS
        .into_iter()
        .filter(|(key, _)| {
            data["providers"]
                .as_array()
                .is_some_and(|values| values.iter().any(|value| value == key))
        })
        .collect();
    let title = match chosen[..] {
        [(_, label)] => label,
        [_, _] => "2 providers",
        _ => "3 providers",
    };
    let names = chosen.iter().map(|(_, label)| *label).collect::<Vec<_>>().join(", ");
    let placeholder = format!("Search {names}");
    let query = DRAFT.lock().unwrap_or_else(|error| error.into_inner()).clone();
    let mode = data["mode"].as_str().unwrap_or("home");
    let request = data["request"].as_u64().unwrap_or(0);
    if SCROLL_REQUEST.swap(request, Relaxed) != request {
        g.reset_menu_scroll(SCROLL);
        g.reset_menu_scroll(HOME_SCROLL);
    }
    let panel = g.style(g.stack(GAP), |s| {
        s.width(1.0);
        s.px::<4>(s.layout.padding, 10.0);
        s.px::<1>(s.layout.min_size + 8, 0.0);
    });
    let mut header = g.style(g.flex(g.div()), |s| {
        s.px::<2>(s.layout.gap, GAP);
        s.put(s.layout.align_items, 4u8);
        s.flex_shrink(0.0);
    });
    if mode != "home" {
        header = g.child(
            header,
            button(
                g,
                g.hover_icon("icons/ArrowSmallLeft.svg", 14.0, MUTED, TEXT),
                "home",
                [0.0; 4],
            ),
        );
    }
    let input = g
        .text_input(
            || g.div(),
            INPUT,
            &query,
            interned_placeholder(&placeholder).unwrap_or("Search GIFs"),
            edit_query,
        )
        .map(|input| {
            // Center the native text line in the clip that hides Mana's standalone border.
            g.style(input, |s| {
                s.put(s.layout.position, 1u8);
                s.px::<1>(s.layout.inset, -8.0);
                s.px::<1>(s.layout.inset + 8, -4.0);
                s.px::<1>(s.layout.inset + 24, -4.0);
            })
        })
        .unwrap_or_else(|| g.text("GIF search unavailable", 12.0, 400.0, MUTED));
    let editor = g.style(g.child(g.flex(g.div()), input), |s| {
        s.flex_grow(1.0);
        s.px::<1>(s.layout.min_size, 0.0);
        s.px::<1>(s.layout.size + 8, 24.0);
        s.put(s.layout.align_items, 4u8);
        s.put(s.layout.overflow, [2u8; 2]);
    });
    let field = g.style(g.flex(g.div()), |s| {
        s.flex_grow(1.0);
        s.px::<1>(s.layout.min_size, 0.0);
        s.px::<1>(s.layout.size + 8, 32.0);
        s.px::<1>(s.layout.padding + 8, 8.0);
        s.px::<1>(s.layout.padding + 24, 8.0);
        s.px::<4>(s.layout.corner_radii, 6.0);
        s.put(s.layout.align_items, 4u8);
        s.px::<2>(s.layout.gap, 4.0);
        s.background(SEARCH_FIELD);
        s.border_with_color(BORDER);
    });
    let search = g.style(g.hover_icon("icons/MagnifyingGlass.svg", 14.0, MUTED, MUTED), |s| {
        s.flex_shrink(0.0);
    });
    let mut field = g.child(g.child(field, search), editor);
    if !query.is_empty() {
        let clear = g.style(g.flex(g.div()), |s| {
            s.px::<2>(s.layout.size, 18.0);
            s.put(s.layout.align_items, 4u8);
            s.put(s.layout.justify_content, 4u8);
            s.flex_shrink(0.0);
        });
        let clear = g.child(clear, g.hover_icon("icons/XSmall.svg", 12.0, MUTED, TEXT));
        field = g.child(field, g.attach_left_click(clear, "clear", click));
    }
    header = g.child(header, field);
    let open = PROVIDERS_OPEN.load(Relaxed);
    let arrow = if open {
        "icons/ChevronSmallUp.svg"
    } else {
        "icons/ChevronSmallDown.svg"
    };
    let select = g.style(g.flex(g.div()), |s| {
        s.px::<1>(s.layout.size, 84.0);
        s.put(s.layout.justify_content, 6u8);
        s.put(s.layout.align_items, 4u8);
    });
    let select = g.child(select, g.text(title, 12.0, 600.0, TEXT));
    let select = g.child(select, g.hover_icon(arrow, 14.0, MUTED, TEXT));
    let select = button(g, select, "providers", FIELD);
    header = g.child(
        header,
        g.style(select, |s| {
            s.px::<4>(s.layout.border_widths, 1.0);
            s.put(s.layout.border_color, 1u32);
            s.put(s.layout.border_color + 4, BORDER);
        }),
    );
    let mut panel = g.child(panel, header);
    let body = match mode {
        "home" => g.scroll_box(
            HOME_SCROLL,
            Some(viewport_height),
            None,
            None,
            false,
            g.child(g.stack(0.0), g.style(home(g, data), |s| s.flex_shrink(0.0))),
        ),
        "results" => result_viewport(g, data, viewport_height),
        "loading" => g.child(g.stack(GAP), g.text("Searching GIFs…", 12.0, 400.0, MUTED)),
        "rate-limited" => g.child(
            g.stack(GAP),
            g.text("Klipy is rate limited. Try again shortly.", 12.0, 400.0, MUTED),
        ),
        "error" => g.child(g.stack(GAP), g.text("Could not load GIFs", 12.0, 400.0, MUTED)),
        _ => {
            let empty = data["emptyLabel"].as_str().unwrap_or("No GIFs found");
            g.child(g.stack(GAP), g.text(empty, 12.0, 400.0, MUTED))
        }
    };
    panel = g.child(panel, body);
    if !matches!(mode, "home" | "results")
        && let Some(suggestions) = suggestion_row(g, data)
    {
        panel = g.child(panel, suggestions);
    }
    if open {
        let menu = g.style(provider_menu(g, &chosen), |s| {
            s.put(s.layout.position, 1u8);
            s.px::<1>(s.layout.inset, 53.0);
            s.px::<1>(s.layout.inset + 8, 10.0);
        });
        panel = g.deferred_overlay(panel, menu, Some(close_providers));
    }
    panel
}

fn suggestion_row(g: &Gpui, data: &Value) -> Option<Div> {
    let items = data["suggestions"].as_array().filter(|items| !items.is_empty())?;
    let mut row = g.style(g.flex(g.div()), |s| {
        s.px::<2>(s.layout.gap, 4.0);
        s.put(s.layout.flex_wrap, 1u8);
        s.flex_shrink(0.0);
    });
    for (index, term) in items.iter().take(5).enumerate() {
        let Some(label) = term.as_str().map(|term| g.text(term, 11.0, 400.0, TEXT)) else {
            continue;
        };
        row = g.child(row, button(g, label, &format!("suggestion:{index}"), FIELD));
    }
    Some(row)
}

type Render = unsafe extern "C-unwind" fn(*mut [u64; 4], *mut c_void, *mut c_void, *const *mut c_void) -> *mut [u64; 4];
/// GifTab's renderer also takes two function pointers, which the hook passes on unchanged.
type RenderTab = unsafe extern "C-unwind" fn(
    *mut [u64; 4],
    *mut c_void,
    *mut c_void,
    *const *mut c_void,
    usize,
    usize,
) -> *mut [u64; 4];

/// Phoenix ships two GIF views: the older GifPicker and the expression picker's GifTab. Each one found gets its own hook.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    Picker,
    Tab,
}

static ORIGINALS: [std::sync::OnceLock<usize>; 2] = [const { std::sync::OnceLock::new() }; 2];

unsafe extern "C-unwind" fn render_picker(
    out: *mut [u64; 4],
    view: *mut c_void,
    window: *mut c_void,
    context: *const *mut c_void,
) -> *mut [u64; 4] {
    // SAFETY: forwarded unchanged from the hooked GifPicker call.
    unsafe { render(View::Picker, [0; 2], out, view, window, context) }
}

unsafe extern "C-unwind" fn render_tab(
    out: *mut [u64; 4],
    view: *mut c_void,
    window: *mut c_void,
    context: *const *mut c_void,
    draw: usize,
    drop: usize,
) -> *mut [u64; 4] {
    // SAFETY: forwarded unchanged from the hooked GifTab call.
    unsafe { render(View::Tab, [draw, drop], out, view, window, context) }
}

/// Calls the hooked view's own renderer.
unsafe fn forward(
    kind: View,
    extra: [usize; 2],
    out: *mut [u64; 4],
    view: *mut c_void,
    window: *mut c_void,
    context: *const *mut c_void,
) -> *mut [u64; 4] {
    let original = *ORIGINALS[kind as usize]
        .get()
        .expect("GIF picker renderer installed before use");
    // SAFETY: install stored the renderer locate checked for this view and its argument count.
    unsafe {
        match kind {
            View::Picker => std::mem::transmute::<usize, Render>(original)(out, view, window, context),
            View::Tab => {
                std::mem::transmute::<usize, RenderTab>(original)(out, view, window, context, extra[0], extra[1])
            }
        }
    }
}

unsafe fn render(
    kind: View,
    extra: [usize; 2],
    out: *mut [u64; 4],
    view: *mut c_void,
    window: *mut c_void,
    context: *const *mut c_void,
) -> *mut [u64; 4] {
    let entries = extensions::visible_for_slot(SLOT);
    let provider = entries.iter().find(|entry| entry.owner != "GifCollections");
    DRAWING_TAB.store(kind == View::Tab, Relaxed);
    if provider.is_none() || !gpui::controls_ready() {
        VIEW.store(0, Relaxed);
        // SAFETY: forward all arguments to the native renderer.
        return unsafe { forward(kind, extra, out, view, window, context) };
    };
    // SAFETY: the validated renderer reads its GPUI app from the first context word.
    let app = unsafe { context.read() };
    let view_id = Gpui::rendered_view_id(window);
    if app.is_null() || view_id == 0 {
        static NO_RENDER_CONTEXT: std::sync::Once = std::sync::Once::new();
        NO_RENDER_CONTEXT.call_once(|| crate::log("gif_picker: no live GPUI render context"));
        // SAFETY: the original handles contexts that cannot host the custom controls.
        return unsafe { forward(kind, extra, out, view, window, context) };
    }
    static FIRST_RENDER: std::sync::Once = std::sync::Once::new();
    FIRST_RENDER.call_once(|| crate::log("gif_picker: rendering provider picker"));
    if VIEW.swap(view_id, Relaxed) != view_id {
        NATIVE_FAVORITES.store(false, Relaxed);
        SELECT_FAVORITES.store(false, Relaxed);
        PROVIDERS_OPEN.store(false, Relaxed);
        SCROLL_REQUEST.store(u64::MAX, Relaxed);
        set_draft("");
        if let Some(entry) = provider {
            dispatch(entry, "open", None);
        }
    }
    let g = Gpui;
    let favorites = provider.is_some() && NATIVE_FAVORITES.load(Relaxed);
    let body = gpui::render_with_app(app, || {
        gpui::with_window(app, window, || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let picker = provider.filter(|_| !favorites).map(|entry| {
                    // SAFETY: the native picker borrows Window for this render.
                    let height = unsafe { Gpui::layout_viewport(window) }
                        .map_or(HEIGHT, |[_, height]| (height - 120.0).clamp(64.0, HEIGHT));
                    content(&g, &entry.meta, height)
                });
                if let Some(picker) = picker {
                    return picker;
                }
                let mut panel = g.stack(GAP);
                if favorites {
                    let back = button(&g, g.text("← Browse GIFs", 12.0, 500.0, TEXT), "browse", FIELD);
                    panel = g.child(panel, back);
                }
                panel
            }))
        })
    });
    let Ok(mut body) = body else {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| crate::log("gif_picker: custom render failed, using Phoenix's picker"));
        // SAFETY: fall back before writing to the native return slot.
        return unsafe { forward(kind, extra, out, view, window, context) };
    };
    if favorites {
        let mode_offset = MODE_OFFSET.load(Relaxed);
        // The mode field belongs to GifPicker, GifTab opens on its own page.
        if SELECT_FAVORITES.swap(false, Relaxed) && kind == View::Picker && mode_offset != 0 {
            // SAFETY: view is the live GifPicker. The native favourites locator
            // verified the mode field used by the BetterGifPicker hook.
            unsafe { crate::patches::better_gif_picker::set_favorites_mode(view.cast(), mode_offset) };
        }
        let mut stock = [0; 4];
        // SAFETY: Phoenix writes the same AnyElement as at the original call site.
        unsafe { forward(kind, extra, &mut stock, view, window, context) };
        body = g.push_any(body, stock);
    }
    g.into_any(body, out.cast());
    out
}

/// The GPUI view adapter calls for each GIF view this build has, with the renderer each one calls.
fn locate(image: &crate::utils::image::Image) -> Result<Vec<(View, Vec<usize>, usize)>, String> {
    let referencing = |anchor: &[u8]| -> std::collections::BTreeSet<usize> {
        image
            .find(anchor)
            .into_iter()
            .flat_map(|at| image.lea_refs(at))
            .filter_map(|site| image.function_start(site))
            .collect()
    };
    // GifPicker draws through a nested page renderer that shares its "gif-picker-page" id. GifTab's renderer
    // names the type, and so do some of its closures, which the adapter check below leaves out.
    let pages = referencing(b"gif-picker-page");
    let pages = pages.iter().copied().filter(|&renderer| {
        image.function_bounds(renderer).is_some_and(|(_, end)| {
            image
                .calls_in(renderer, end)
                .iter()
                .any(|&(_, target)| pages.contains(&target) && target != renderer)
        })
    });
    let tabs = referencing(b"discord_desktop_expression_picker_view::gif::GifTab");
    let mut found = Vec::new();
    for (kind, renderers) in [(View::Picker, pages.collect()), (View::Tab, tabs)] {
        let adapters = adapters(image, &renderers);
        // A view can have more than one adapter, Windows builds call GifTab's renderer from two.
        let called: std::collections::BTreeSet<_> = adapters.iter().map(|&(_, renderer)| renderer).collect();
        let renderer = match called.into_iter().collect::<Vec<_>>().as_slice() {
            [] => continue,
            &[renderer] => renderer,
            many => return Err(format!("{kind:?} view adapters call {} renderers", many.len())),
        };
        let arguments = if kind == View::Tab { 6 } else { 4 };
        crate::utils::arguments::forwards(image, renderer, arguments)
            .map_err(|error| error.describe("GIF picker renderer"))?;
        found.push((kind, adapters.iter().map(|&(site, _)| site).collect(), renderer));
    }
    if found.is_empty() {
        return Err("no GIF picker view adapter".into());
    }
    Ok(found)
}

/// Calls into one of `renderers` set up like a GPUI view adapter: an AnyElement return slot, the live view,
/// the window and a context record whose first word points to the app.
fn adapters(image: &crate::utils::image::Image, renderers: &std::collections::BTreeSet<usize>) -> Vec<(usize, usize)> {
    use iced_x86::{Code, Decoder, DecoderOptions, Mnemonic, Register};

    let [out_reg, view_reg, window_reg, cx_reg] = match crate::utils::arguments::abi(image) {
        Ok(crate::utils::arguments::Abi::Win64) => [Register::RCX, Register::RDX, Register::R8, Register::R9],
        _ => [Register::RDI, Register::RSI, Register::RDX, Register::RCX],
    };
    // Windows builds address locals off rbp, Linux builds off rsp, and may pass rsp itself.
    let local = |ins: &iced_x86::Instruction, reg| {
        ins.op0_register() == reg
            && (ins.mnemonic() == Mnemonic::Lea && matches!(ins.memory_base(), Register::RBP | Register::RSP)
                || matches!(ins.code(), Code::Mov_rm64_r64 | Code::Mov_r64_rm64) && ins.op1_register() == Register::RSP)
    };
    let moved = |ins: &iced_x86::Instruction, reg| {
        matches!(ins.code(), Code::Mov_rm64_r64 | Code::Mov_r64_rm64)
            && ins.op0_register() == reg
            && ins.op1_register().is_gpr64()
            && ins.op1_register() != Register::RSP
    };
    let mut found = Vec::new();
    for &renderer in renderers {
        for site in image.callers(renderer) {
            let Some((start, end)) = image.function_bounds(site) else {
                continue;
            };
            let Some(bytes) = image.read(start, end - start) else {
                continue;
            };
            let body: Vec<_> = Decoder::with_ip(64, bytes, start as u64, DecoderOptions::NONE)
                .into_iter()
                .collect();
            let Some(index) = body.iter().position(|ins| ins.ip() as usize == site) else {
                continue;
            };
            let Some(setup) = index.checked_sub(4).and_then(|start| body.get(start..index)) else {
                continue;
            };
            if setup.iter().any(|ins| local(ins, out_reg))
                && setup.iter().any(|ins| local(ins, cx_reg))
                && setup.iter().any(|ins| moved(ins, view_reg))
                && setup.iter().any(|ins| moved(ins, window_reg))
            {
                found.push((site, renderer));
            }
        }
    }
    found
}

pub(crate) fn prepare(image: &crate::utils::image::Image) {
    TRACE_DRAW.store(std::env::var_os("EQUICORD_TRACE_GIF_PICKER").is_some(), Relaxed);
    if ORIGINALS.iter().all(|original| original.get().is_none()) {
        return;
    }
    match gpui::prepare_for_gif_picker(image) {
        Ok(()) => crate::log("gif_picker: controls and search input ready"),
        Err(error) => crate::log(&format!("gif_picker: could not prepare search controls: {error}")),
    }
}

pub(crate) fn install(image: &crate::utils::image::Image) -> String {
    let adapters = match locate(image) {
        Ok(adapters) => adapters,
        Err(error) => return format!("gif_picker: {error}"),
    };
    if let Ok(targets) = crate::patches::better_gif_picker::locate_better_gif_picker(image) {
        MODE_OFFSET.store(targets.mode_off, Relaxed);
    }
    let mut report = Vec::new();
    for (kind, sites, renderer) in adapters {
        let detour = match kind {
            View::Picker => render_picker as *const () as usize,
            View::Tab => render_tab as *const () as usize,
        };
        for site in sites {
            let hooked = crate::utils::hook::replace_direct_call(image, site, renderer, detour, || {
                let installed = ORIGINALS[kind as usize].get_or_init(|| renderer);
                (*installed == renderer)
                    .then_some(())
                    .ok_or("GIF picker renderer already installed")
            });
            report.push(match hooked {
                Ok(()) => format!("{kind:?} view adapter hooked at {:#x}", site - image.base),
                Err(error) => format!("{kind:?} view adapter at {:#x}: {error}", site - image.base),
            });
        }
    }
    format!("gif_picker: {}", report.join(", "))
}

#[cfg(test)]
#[test]
fn locates_the_native_gif_picker_view_adapter() {
    use crate::utils::pins::Pins;
    for variable in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(variable) else {
            continue;
        };
        let adapters = locate(&image).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let mut pins = Pins::open(&image, "gif_picker");
        for kind in [View::Picker, View::Tab] {
            let found = adapters.iter().find(|adapter| adapter.0 == kind);
            if let Some((_, sites, renderer)) = found {
                assert!(sites.iter().all(|site| image.callers(*renderer).contains(site)));
            }
            let name = if kind == View::Picker { "picker" } else { "tab" };
            pins.addresses(
                &format!("{name}_adapter_sites"),
                found.into_iter().flat_map(|adapter| adapter.1.iter().copied()),
            );
            pins.pin(
                &format!("{name}_renderer"),
                found.map(|adapter| crate::utils::pins::Address(adapter.2 - image.base)),
            );
        }
    }
}

#[cfg(test)]
#[test]
fn masonry_keeps_later_tiles_reachable_without_mounting_the_whole_grid() {
    let (tiles, extent) = masonry([100.0; 90], 2);
    assert_eq!(tiles.len(), 90);
    assert_eq!(tiles[0].column, 0);
    assert_eq!(tiles[1].column, 1);
    assert_eq!(tiles[2].top, 108.0);
    assert_eq!(extent, 4852.0);
    assert_eq!(tiles.iter().filter(|tile| tile.near(0.0, HEIGHT)).count(), 14);
    let end = extent - HEIGHT;
    assert!(!tiles[0].near(end, HEIGHT));
    assert!(tiles[89].near(end, HEIGHT));
}
