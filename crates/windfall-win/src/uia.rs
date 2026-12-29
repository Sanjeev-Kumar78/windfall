//! UI Automation on a dedicated MTA thread. One cache request per snapshot, so
//! a whole window costs a single cross-process round trip. Password values are
//! never read. Elements from the last snapshot are kept on the worker so
//! `press #N` acts on the very element the model saw, after re-checking it.

use crate::winlist;
use anyhow::{anyhow, bail, Context, Result};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use std::sync::OnceLock;
use std::time::Duration;
use windfall_core::{Element, Rect};
use windows::core::{Interface, BSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Best default for the element: invoke, toggle, select, expand, or focus.
    Press,
    Focus,
    SetValue,
}

enum Req {
    Snapshot { hwnd: isize, max: usize, reply: Sender<Result<Vec<Element>>> },
    Act { id: u32, action: Action, text: String, reply: Sender<Result<String>> },
    At { x: i32, y: i32, reply: Sender<Option<Element>> },
    HitRisky { x: i32, y: i32, child: Option<(isize, isize)>, reply: Sender<Option<Element>> },
    Of { hwnd: isize, reply: Sender<Option<Element>> },
    PressAt { x: i32, y: i32, child: isize, window: isize, reply: Sender<Result<String>> },
    Focused { reply: Sender<Option<Element>> },
    Shortcuts { hwnd: isize, reply: Sender<Result<Vec<(String, String)>>> },
    Accel { hwnd: isize, combo: String, reply: Sender<Result<Option<String>>> },
    Scroll { x: i32, y: i32, dir: u8, notches: u8, child: isize, window: isize, reply: Sender<Result<String>> },
}

static WORKER: OnceLock<Sender<Req>> = OnceLock::new();

fn worker() -> &'static Sender<Req> {
    WORKER.get_or_init(|| {
        let (tx, rx) = unbounded::<Req>();
        std::thread::Builder::new()
            .name("windfall-uia".into())
            .spawn(move || run(rx))
            .expect("spawn uia thread");
        tx
    })
}

fn call<T>(make: impl FnOnce(Sender<T>) -> Req, timeout: Duration) -> Result<T> {
    let (tx, rx) = bounded(1);
    worker().send(make(tx)).map_err(|_| anyhow!("UI Automation worker stopped"))?;
    rx.recv_timeout(timeout).map_err(|_| anyhow!("UI Automation timed out (the app may be busy)"))
}

/// Interactive elements of a top-level window, numbered from 1.
pub fn snapshot(hwnd: isize, max: usize) -> Result<Vec<Element>> {
    call(|reply| Req::Snapshot { hwnd, max, reply }, Duration::from_secs(8))?
}

pub fn act(id: u32, action: Action, text: &str) -> Result<String> {
    call(|reply| Req::Act { id, action, text: text.to_string(), reply }, Duration::from_secs(8))?
}

pub fn element_at(x: i32, y: i32) -> Option<Element> {
    call(|reply| Req::At { x, y, reply }, Duration::from_secs(3)).ok().flatten()
}

/// Hit-test for safety gating: finds the element at `(x, y)` (looking through
/// Windfall's panel via `child = Some((hwnd, window))` when needed) and walks up
/// to 6 containing ancestors matching `press_at_impl`, returning the first
/// password/sensitive/risky control or the innermost element.
pub fn hit_test_risky(x: i32, y: i32, child: Option<(isize, isize)>) -> Option<Element> {
    call(|reply| Req::HitRisky { x, y, child, reply }, Duration::from_secs(3)).ok().flatten()
}

/// Scroll the scrollable element under a point through UI Automation (no
/// focus, no pointer), checking the scroll position really moved.
/// `dir`: 0 up, 1 down, 2 left, 3 right. Err if nothing scrollable is there.
pub fn scroll_at(x: i32, y: i32, dir: u8, notches: u8, child: isize, window: isize) -> Result<String> {
    call(|reply| Req::Scroll { x, y, dir, notches, child, window, reply }, Duration::from_secs(6))?
}

/// Invoke the control in a window that advertises this shortcut (its
/// AcceleratorKey, in `shortcut::canon` form). None if no control has it.
pub fn invoke_accelerator(hwnd: isize, combo: &str) -> Result<Option<String>> {
    call(|reply| Req::Accel { hwnd, combo: combo.to_string(), reply }, Duration::from_secs(6))?
}

/// Press the control at a point through UI Automation (invoke, toggle,
/// select or expand), looking through other processes' windows on top
/// (Windfall's own panel): `child` is the target app's window under the point.
pub fn press_at(x: i32, y: i32, child: isize, window: isize) -> Result<String> {
    call(|reply| Req::PressAt { x, y, child, window, reply }, Duration::from_secs(6))?
}

/// The element for a window handle (a child window under a point).
pub fn element_of(hwnd: isize) -> Option<Element> {
    call(|reply| Req::Of { hwnd, reply }, Duration::from_secs(3)).ok().flatten()
}

pub fn focused() -> Option<Element> {
    call(|reply| Req::Focused { reply }, Duration::from_secs(3)).ok().flatten()
}

struct State {
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    last: Vec<(Element, IUIAutomationElement)>,
}

fn run(rx: Receiver<Req>) {
    let state = unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        init()
    };
    let mut state = match state {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("UI Automation unavailable: {e:#}");
            for req in rx {
                match req {
                    Req::Snapshot { reply, .. } => drop(reply.send(Err(anyhow!("UI Automation unavailable")))),
                    Req::Act { reply, .. } => drop(reply.send(Err(anyhow!("UI Automation unavailable")))),
                    Req::At { reply, .. } | Req::HitRisky { reply, .. } | Req::Of { reply, .. } | Req::Focused { reply } => drop(reply.send(None)),
                    Req::Accel { reply, .. } => drop(reply.send(Ok(None))),
                    Req::Shortcuts { reply, .. } => drop(reply.send(Ok(Vec::new()))),
                    Req::Scroll { reply, .. } | Req::PressAt { reply, .. } => drop(reply.send(Err(anyhow!("UI Automation unavailable")))),
                }
            }
            return;
        }
    };
    for req in rx {
        match req {
            Req::Snapshot { hwnd, max, reply } => {
                let r = unsafe { snapshot_impl(&mut state, HWND(hwnd as *mut _), max) };
                let _ = reply.send(r);
            }
            Req::Act { id, action, text, reply } => {
                let r = unsafe { act_impl(&state, id, action, &text) };
                let _ = reply.send(r);
            }
            Req::At { x, y, reply } => {
                let r = unsafe { state.uia.ElementFromPoint(POINT { x, y }).ok().and_then(|e| describe(&e, 0)) };
                let _ = reply.send(r);
            }
            Req::HitRisky { x, y, child, reply } => {
                let r = unsafe { hit_test_risky_impl(&state, x, y, child) };
                let _ = reply.send(r);
            }
            Req::PressAt { x, y, child, window, reply } => {
                let r = unsafe { press_at_impl(&state, x, y, HWND(child as *mut _), window) };
                let _ = reply.send(r);
            }
            Req::Of { hwnd, reply } => {
                let r = unsafe { state.uia.ElementFromHandle(HWND(hwnd as *mut _)).ok().and_then(|e| describe(&e, 0)) };
                let _ = reply.send(r);
            }
            Req::Focused { reply } => {
                let r = unsafe { state.uia.GetFocusedElement().ok().and_then(|e| describe(&e, 0)) };
                let _ = reply.send(r);
            }
            Req::Scroll { x, y, dir, notches, child, window, reply } => {
                let r = unsafe { scroll_impl(&state, x, y, dir, notches, HWND(child as *mut _), window) };
                let _ = reply.send(r);
            }
            Req::Shortcuts { hwnd, reply } => {
                let r = unsafe { shortcuts_impl(&state, HWND(hwnd as *mut _)) };
                let _ = reply.send(r);
            }
            Req::Accel { hwnd, combo, reply } => {
                let r = unsafe { accel_impl(&state, HWND(hwnd as *mut _), &combo) };
                let _ = reply.send(r);
            }
        }
    }
}

unsafe fn init() -> Result<State> {
    let uia: IUIAutomation = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
        .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
        .context("CoCreateInstance(CUIAutomation)")?;
    if let Ok(u2) = uia.cast::<IUIAutomation2>() {
        let _ = u2.SetConnectionTimeout(2000);
        let _ = u2.SetTransactionTimeout(5000);
    }
    let cache = uia.CreateCacheRequest()?;
    for p in [
        UIA_NamePropertyId,
        UIA_ControlTypePropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_IsEnabledPropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_IsPasswordPropertyId,
        UIA_HasKeyboardFocusPropertyId,
        UIA_IsInvokePatternAvailablePropertyId,
        UIA_IsValuePatternAvailablePropertyId,
        UIA_IsTogglePatternAvailablePropertyId,
        UIA_IsExpandCollapsePatternAvailablePropertyId,
        UIA_ExpandCollapseExpandCollapseStatePropertyId,
        UIA_IsSelectionItemPatternAvailablePropertyId,
        UIA_IsKeyboardFocusablePropertyId,
    ] {
        cache.AddProperty(p)?;
    }
    cache.SetTreeScope(TreeScope_Element)?;
    Ok(State { uia, cache, last: Vec::new() })
}

fn role(ct: UIA_CONTROLTYPE_ID) -> Option<&'static str> {
    Some(match ct {
        UIA_ButtonControlTypeId | UIA_SplitButtonControlTypeId => "btn",
        UIA_CheckBoxControlTypeId => "chk",
        UIA_ComboBoxControlTypeId => "combo",
        UIA_EditControlTypeId => "edit",
        UIA_HyperlinkControlTypeId => "link",
        UIA_ListItemControlTypeId => "item",
        UIA_ListControlTypeId => "list",
        UIA_MenuItemControlTypeId => "mi",
        UIA_MenuControlTypeId => "menu",
        UIA_RadioButtonControlTypeId => "radio",
        UIA_SliderControlTypeId => "slider",
        UIA_SpinnerControlTypeId => "spin",
        UIA_TabItemControlTypeId => "tab",
        UIA_TextControlTypeId => "text",
        UIA_TreeItemControlTypeId => "node",
        UIA_DataItemControlTypeId => "row",
        UIA_DocumentControlTypeId => "doc",
        UIA_HeaderItemControlTypeId => "col",
        UIA_ImageControlTypeId => "img",
        UIA_TabControlTypeId => "tabs",
        UIA_TreeControlTypeId => "tree",
        UIA_DataGridControlTypeId | UIA_TableControlTypeId => "grid",
        UIA_GroupControlTypeId => "group",
        UIA_CustomControlTypeId => "custom",
        UIA_PaneControlTypeId => "pane",
        _ => return None,
    })
}

unsafe fn cached_bool(e: &IUIAutomationElement, id: UIA_PROPERTY_ID) -> bool {
    e.GetCachedPropertyValue(id).ok().and_then(|v: VARIANT| bool::try_from(&v).ok()).unwrap_or(false)
}

unsafe fn current_value(e: &IUIAutomationElement) -> Option<String> {
    let p: IUIAutomationValuePattern = e.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
    let s = p.CurrentValue().ok()?.to_string();
    (!s.is_empty()).then_some(s)
}

fn rect_of(r: windows::Win32::Foundation::RECT) -> Rect {
    Rect::new(r.left, r.top, r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top))
}

unsafe fn find_smallest_at(st: &State, x: i32, y: i32, child: HWND) -> Option<IUIAutomationElement> {
    let root = st.uia.ElementFromHandle(child).ok()?;
    let cond = st.uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false)).ok()?;
    let cache = st.uia.CreateCacheRequest().ok()?;
    cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
    let all = root.FindAllBuildCache(TreeScope_Subtree, &cond, &cache).ok()?;
    let len = all.Length().ok()?;
    let mut best: Option<(i64, IUIAutomationElement)> = None;
    for i in 0..len {
        let Ok(c) = all.GetElement(i) else { continue };
        let Ok(r) = c.CachedBoundingRectangle() else { continue };
        if r.left <= x && x < r.right && r.top <= y && y < r.bottom {
            let w = r.right as i64 - r.left as i64;
            let h = r.bottom as i64 - r.top as i64;
            if w <= 0 || h <= 0 {
                continue;
            }
            let area = w.saturating_mul(h);
            if best.as_ref().is_none_or(|(a, _)| area < *a) {
                best = Some((area, c));
            }
        }
    }
    best.map(|b| b.1)
}

/// Is the element part of top-level window `window` (or its menu or dialog)?
/// Not just the same process: that may be another window of the same app.
unsafe fn in_window(st: &State, e: &IUIAutomationElement, window: isize) -> bool {
    let Ok(walker) = st.uia.ControlViewWalker() else { return false };
    let mut cur = Some(e.clone());
    for _ in 0..40 {
        let Some(el) = cur.take() else { break };
        if let Some(h) = el.CurrentNativeWindowHandle().ok().filter(|h| !h.is_invalid()) {
            let root = windows::Win32::UI::WindowsAndMessaging::GetAncestor(h, windows::Win32::UI::WindowsAndMessaging::GA_ROOT);
            return crate::winlist::belongs(root.0 as isize, window);
        }
        cur = walker.GetParentElement(&el).ok();
    }
    false
}

unsafe fn hit_test_risky_impl(st: &State, x: i32, y: i32, child: Option<(isize, isize)>) -> Option<Element> {
    let start = match child {
        Some((h, window)) => st
            .uia
            .ElementFromPoint(POINT { x, y })
            .ok()
            .filter(|e| in_window(st, e, window))
            .or_else(|| find_smallest_at(st, x, y, HWND(h as *mut _))),
        None => st.uia.ElementFromPoint(POINT { x, y }).ok(),
    }?;
    let contains = |e: &IUIAutomationElement| {
        e.CurrentBoundingRectangle()
            .map(|r| r.left <= x && x < r.right && r.top <= y && y < r.bottom)
            .unwrap_or(false)
    };
    let walker = st.uia.ControlViewWalker().ok()?;
    let mut first_desc: Option<Element> = None;
    let mut cur = Some(start);
    for _ in 0..6 {
        let Some(el) = cur.take() else { break };
        if let Some(d) = describe(&el, 0) {
            if d.password || windfall_core::safety::is_sensitive_field(&d.name) || windfall_core::safety::is_risky_name(&d.name) {
                return Some(d);
            }
            if first_desc.is_none() {
                first_desc = Some(d);
            }
        }
        cur = walker.GetParentElement(&el).ok().filter(|p| contains(p));
    }
    first_desc
}

/// Live description of one element (used for `at` and `focused`). Never reads
/// a password value.
unsafe fn describe(e: &IUIAutomationElement, id: u32) -> Option<Element> {
    let ct = e.CurrentControlType().ok()?;
    let password = e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
    let r = rect_of(e.CurrentBoundingRectangle().ok()?);
    Some(Element {
        id,
        role: role(ct).unwrap_or("other").to_string(),
        name: e.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
        rect: r,
        enabled: e.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true),
        focused: e.CurrentHasKeyboardFocus().map(|b| b.as_bool()).unwrap_or(false),
        password,
        value: None,
        runtime_id: vec![],
        patterns: vec![],
    })
}

unsafe fn snapshot_impl(st: &mut State, hwnd: HWND, max: usize) -> Result<Vec<Element>> {
    st.last.clear();
    if winlist::is_hung(hwnd) {
        bail!("the window is not responding");
    }
    let root = st.uia.ElementFromHandle(hwnd).context("ElementFromHandle")?;
    let window = winlist::window_rect(hwnd);
    // Let the provider skip off-screen elements itself: Chromium pages hold
    // thousands of them, and fetching then discarding them was ~90% of the
    // observation time.
    let onscreen = st.uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
    let cond = st.uia.CreateAndCondition(&st.uia.ControlViewCondition()?, &onscreen)?;
    let mut tries = 0;
    let found = loop {
        let arr = root.FindAllBuildCache(TreeScope_Descendants, &cond, &st.cache)?;
        // Chromium builds its tree lazily: the first query may be nearly empty.
        if arr.Length()? >= 3 || tries >= 1 {
            break arr;
        }
        tries += 1;
        std::thread::sleep(Duration::from_millis(300));
    };
    let n = found.Length()?;
    let mut out: Vec<(Element, IUIAutomationElement)> = Vec::new();
    let mut password_rects: Vec<Rect> = Vec::new();
    let mut popup_rects: Vec<Rect> = Vec::new();
    for i in 0..n {
        let Ok(e) = found.GetElement(i) else { continue };
        let Ok(ct) = e.CachedControlType() else { continue };
        let Some(role) = role(ct) else { continue };
        if cached_bool(&e, UIA_IsOffscreenPropertyId) {
            continue;
        }
        let Ok(r) = e.CachedBoundingRectangle() else { continue };
        let rect = rect_of(r);
        if rect.w < 3 || rect.h < 3 || rect.intersect(&window).is_empty() {
            continue;
        }
        let name = e.CachedName().map(|b| b.to_string()).unwrap_or_default();
        if role == "pane" && name == "PopupHost" {
            popup_rects.push(rect);
            continue;
        }
        let password = cached_bool(&e, UIA_IsPasswordPropertyId);
        if password {
            password_rects.push(rect);
        }
        let mut patterns = Vec::new();
        for (pid, label) in [
            (UIA_IsInvokePatternAvailablePropertyId, "invoke"),
            (UIA_IsValuePatternAvailablePropertyId, "value"),
            (UIA_IsTogglePatternAvailablePropertyId, "toggle"),
            (UIA_IsExpandCollapsePatternAvailablePropertyId, "expand"),
            (UIA_IsSelectionItemPatternAvailablePropertyId, "select"),
        ] {
            if cached_bool(&e, pid) {
                patterns.push(label.to_string());
            }
        }
        // Without this the model cannot tell an open folder from a closed one.
        if patterns.iter().any(|p| p == "expand") {
            let state = e.GetCachedPropertyValue(UIA_ExpandCollapseExpandCollapseStatePropertyId).ok().and_then(|v: VARIANT| i32::try_from(&v).ok());
            match state.map(ExpandCollapseState) {
                Some(ExpandCollapseState_Expanded | ExpandCollapseState_PartiallyExpanded) => patterns.push("open".into()),
                Some(ExpandCollapseState_Collapsed) => patterns.push("closed".into()),
                _ => {}
            }
        }
        let focusable = cached_bool(&e, UIA_IsKeyboardFocusablePropertyId);
        // Containers only when they are actionable or named text areas.
        let keep = match role {
            "pane" | "group" | "custom" => !name.is_empty() && (!patterns.is_empty() || focusable),
            "text" | "img" => !name.trim().is_empty(),
            "list" | "tree" | "tabs" | "grid" | "menu" => !name.is_empty(),
            _ => true,
        };
        if !keep {
            continue;
        }
        out.push((
            Element {
                id: 0,
                role: role.to_string(),
                name,
                rect,
                enabled: cached_bool(&e, UIA_IsEnabledPropertyId),
                focused: cached_bool(&e, UIA_HasKeyboardFocusPropertyId),
                password,
                value: None,
                runtime_id: vec![],
                patterns,
            },
            e,
        ));
    }
    // Drop elements inside password fields, transient PopupHost tooltips, and
    // duplicate `item` wrappers around same-named interactive controls (e.g. Paint shapes).
    out.retain(|(el, _)| el.password || !password_rects.iter().any(|p| p.contains(el.rect.center().0, el.rect.center().1)));
    out.retain(|(el, _)| !(el.role == "text" && popup_rects.iter().any(|p| p.contains(el.rect.center().0, el.rect.center().1))));
    let drop_items = wrapper_item_indices(out.iter().map(|(el, _)| el));
    if !drop_items.is_empty() {
        let mut idx = 0usize;
        out.retain(|_| {
            let keep = !drop_items.contains(&idx);
            idx += 1;
            keep
        });
    }
    // Prefer interactive elements when over budget.
    if out.len() > max {
        let score = |el: &Element| match el.role.as_str() {
            "text" | "img" | "pane" | "group" | "custom" | "list" | "tree" | "tabs" | "grid" | "menu" => 1,
            _ => 0,
        };
        let mut idx: Vec<usize> = (0..out.len()).collect();
        idx.sort_by_key(|&i| (score(&out[i].0), i));
        let mut keep: Vec<usize> = idx.into_iter().take(max).collect();
        keep.sort();
        let mut kept = Vec::with_capacity(max);
        for (i, item) in out.into_iter().enumerate() {
            if keep.binary_search(&i).is_ok() {
                kept.push(item);
            }
        }
        out = kept;
    }
    // Values of plain text fields only (cheap: few per window).
    let mut reads = 0;
    for (n, (el, e)) in out.iter_mut().enumerate() {
        el.id = n as u32 + 1;
        if !el.password && matches!(el.role.as_str(), "edit" | "combo") && reads < 15 {
            el.value = current_value(e).map(|v| v.chars().take(80).collect());
            reads += 1;
        }
    }
    st.last = out;
    Ok(st.last.iter().map(|(el, _)| el.clone()).collect())
}

unsafe fn press_at_impl(st: &State, x: i32, y: i32, child: HWND, window: isize) -> Result<String> {
    let contains = |e: &IUIAutomationElement| e.CurrentBoundingRectangle().map(|r| r.left <= x && x < r.right && r.top <= y && y < r.bottom).unwrap_or(false);
    // The element at the point, if it belongs to the target app; otherwise
    // (something of ours is on top) the smallest element of the target window there.
    let e = st
        .uia
        .ElementFromPoint(POINT { x, y })
        .ok()
        .filter(|e| in_window(st, e, window))
        .or_else(|| find_smallest_at(st, x, y, child));
    let walker = st.uia.ControlViewWalker()?;
    let mut cur = e;
    for _ in 0..6 {
        let Some(el) = cur.take() else { break };
        if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
            bail!("that point is a password field");
        }
        if !el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false) {
            bail!("that control is disabled");
        }
        let name = el.CurrentName().map(|b| b.to_string()).unwrap_or_default();
        if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
            invoke(&p)?;
            return Ok(format!("pressed \"{name}\""));
        }
        if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
            p.Toggle()?;
            return Ok(format!("toggled \"{name}\""));
        }
        if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
            p.Select()?;
            return Ok(format!("selected \"{name}\""));
        }
        if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
            let open = p.CurrentExpandCollapseState().map(|s| s == ExpandCollapseState_Expanded).unwrap_or(false);
            if open { p.Collapse()? } else { p.Expand()? };
            return Ok(format!("{} \"{name}\"", if open { "collapsed" } else { "expanded" }));
        }
        cur = walker.GetParentElement(&el).ok().filter(|p| contains(p));
    }
    bail!("nothing pressable there")
}

unsafe fn scroll_impl(st: &State, x: i32, y: i32, dir: u8, notches: u8, child: HWND, window: isize) -> Result<String> {
    let vertical = dir < 2;
    let start = st
        .uia
        .ElementFromPoint(POINT { x, y })
        .ok()
        .filter(|e| in_window(st, e, window))
        .or_else(|| find_smallest_at(st, x, y, child))
        .context("nothing at that point")?;
    let walker = st.uia.ControlViewWalker()?;
    // The element under the point, or the nearest ancestor that scrolls this way.
    let mut cur = Some(start);
    let mut found: Option<IUIAutomationScrollPattern> = None;
    for _ in 0..25 {
        let Some(e) = cur.take() else { break };
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) {
            let can = if vertical { p.CurrentVerticallyScrollable() } else { p.CurrentHorizontallyScrollable() };
            if can.map(|b| b.as_bool()).unwrap_or(false) {
                found = Some(p);
                break;
            }
        }
        cur = walker.GetParentElement(&e).ok();
    }
    let p = found.ok_or_else(|| anyhow!("nothing scrollable under that point"))?;
    let pos = |p: &IUIAutomationScrollPattern| if vertical { p.CurrentVerticalScrollPercent() } else { p.CurrentHorizontalScrollPercent() }.unwrap_or(-1.0);
    let before = pos(&p);
    let forward = dir == 1 || dir == 3;
    if (forward && before >= 99.9) || (!forward && (0.0..=0.1).contains(&before)) {
        return Ok(format!("already at the {}", match dir { 0 => "top", 1 => "bottom", 2 => "left edge", _ => "right edge" }));
    }
    let amount = if forward { ScrollAmount_SmallIncrement } else { ScrollAmount_SmallDecrement };
    // One wheel notch is about three lines.
    for _ in 0..(notches.max(1) as u32 * 3).min(60) {
        let r = if vertical { p.Scroll(ScrollAmount_NoAmount, amount) } else { p.Scroll(amount, ScrollAmount_NoAmount) };
        if r.is_err() {
            break;
        }
    }
    let after = pos(&p);
    if before < 0.0 || after < 0.0 {
        return Ok("scrolled (app does not report scroll percent)".into());
    }
    if (after - before).abs() < 0.01 {
        bail!("the scroll position did not change");
    }
    Ok(format!("scrolled from {before:.1}% to {after:.1}%"))
}

/// Invoke, treating "an event was unable to invoke any of the subscribers" as
/// done: Chromium returns it when the press itself removed the control (a link
/// that left the page). Pressing again would press something else.
unsafe fn invoke(p: &IUIAutomationInvokePattern) -> Result<String> {
    const EVENT_E_ALL_SUBSCRIBERS_FAILED: u32 = 0x8004_0201;
    match p.Invoke() {
        Ok(()) => Ok("invoked".into()),
        Err(e) if e.code().0 as u32 == EVENT_E_ALL_SUBSCRIBERS_FAILED => Ok("invoked; the page changed while pressing, so look before the next step".into()),
        Err(e) => Err(e.into()),
    }
}

/// Every shortcut the window's controls advertise, as (name, "ctrl+s").
pub fn shortcuts(hwnd: isize) -> Result<Vec<(String, String)>> {
    call(|reply| Req::Shortcuts { hwnd, reply }, Duration::from_secs(6))?
}

unsafe fn shortcuts_impl(st: &State, hwnd: HWND) -> Result<Vec<(String, String)>> {
    if winlist::is_hung(hwnd) {
        bail!("the window is not responding");
    }
    let root = st.uia.ElementFromHandle(hwnd).context("ElementFromHandle")?;
    let empty = st.uia.CreatePropertyCondition(UIA_AcceleratorKeyPropertyId, &VARIANT::from(BSTR::new()))?;
    let cond = st.uia.CreateNotCondition(&empty)?;
    let cache = st.uia.CreateCacheRequest()?;
    for p in [UIA_NamePropertyId, UIA_AcceleratorKeyPropertyId] {
        cache.AddProperty(p)?;
    }
    let found = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?;
    let mut out: Vec<(String, String)> = Vec::new();
    for i in 0..found.Length()?.min(300) {
        let Ok(e) = found.GetElement(i) else { continue };
        let name = e.CachedName().map(|b| b.to_string()).unwrap_or_default();
        let accel = e.CachedAcceleratorKey().map(|b| b.to_string()).unwrap_or_default();
        let combo = accel.split([',', ';']).find_map(crate::shortcut::canon_text);
        if let Some(c) = combo.filter(|_| !name.trim().is_empty()) {
            if !out.iter().any(|(_, k)| *k == c) {
                out.push((name, c));
            }
        }
    }
    Ok(out)
}

unsafe fn accel_impl(st: &State, hwnd: HWND, combo: &str) -> Result<Option<String>> {
    if winlist::is_hung(hwnd) {
        bail!("the window is not responding");
    }
    let root = st.uia.ElementFromHandle(hwnd).context("ElementFromHandle")?;
    let empty = st.uia.CreatePropertyCondition(UIA_AcceleratorKeyPropertyId, &VARIANT::from(BSTR::new()))?;
    let has_accel = st.uia.CreateNotCondition(&empty)?;
    let onscreen = st.uia.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &VARIANT::from(false))?;
    let cond = st.uia.CreateAndCondition(&has_accel, &onscreen)?;
    let cache = st.uia.CreateCacheRequest()?;
    for p in [UIA_NamePropertyId, UIA_AcceleratorKeyPropertyId, UIA_IsEnabledPropertyId] {
        cache.AddProperty(p)?;
    }
    let found = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?;
    for i in 0..found.Length()? {
        let Ok(e) = found.GetElement(i) else { continue };
        let accel = e.CachedAcceleratorKey().map(|b| b.to_string()).unwrap_or_default();
        // Some apps list several: "Ctrl+S, Shift+F12".
        if !accel.split([',', ';']).any(|a| crate::shortcut::canon_text(a).as_deref() == Some(combo)) {
            continue;
        }
        let name = e.CachedName().map(|b| b.to_string()).unwrap_or_default();
        if !cached_bool(&e, UIA_IsEnabledPropertyId) {
            bail!("\"{name}\" ({combo}) is disabled in this app right now");
        }
        if windfall_core::safety::is_risky_name(&name) {
            bail!("{combo} runs \"{name}\"; use press #N on it so you can confirm, or Drive mode");
        }
        if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
            p.Invoke()?;
        } else if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
            p.Toggle()?;
        } else {
            continue;
        }
        return Ok(Some(format!("invoked \"{name}\"")));
    }
    Ok(None)
}

unsafe fn act_impl(st: &State, id: u32, action: Action, text: &str) -> Result<String> {
    let Some((seen, e)) = st.last.iter().find(|(el, _)| el.id == id) else {
        bail!("stale_target: no element #{id} in the current list");
    };
    // Re-check: same name, still on screen near the same place.
    let name_now = e.CurrentName().map(|b| b.to_string()).map_err(|_| anyhow!("stale_target: #{id} is gone"))?;
    if name_now != seen.name {
        bail!("stale_target: #{id} changed from {:?} to {:?}", seen.name, name_now);
    }
    if let Ok(r) = e.CurrentBoundingRectangle() {
        let r = rect_of(r);
        let (ax, ay) = r.center();
        let (bx, by) = seen.rect.center();
        if (ax - bx).abs() > 40 || (ay - by).abs() > 40 {
            bail!("stale_target: #{id} moved");
        }
    }
    if !e.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true) {
        bail!("#{id} {:?} is disabled", seen.name);
    }
    match action {
        Action::Focus => {
            e.SetFocus()?;
            Ok("focused".into())
        }
        Action::SetValue => {
            if seen.password || e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                bail!("Windfall never fills password fields by element; ask the user");
            }
            if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) {
                if !p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                    let _ = e.SetFocus();
                    p.SetValue(&BSTR::from(text))?;
                    return Ok("value set".into());
                }
            }
            // No ValuePattern: focus it and let the caller type.
            e.SetFocus()?;
            Ok("focused (type next)".into())
        }
        Action::Press => {
            if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                let r = invoke(&p)?;
                // Say what a folder or section did, so it is not pressed again.
                if let Some(was) = seen.is_open() {
                    let folder = e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId);
                    for _ in 0..8 {
                        let now = folder.as_ref().ok().and_then(|f| f.CurrentExpandCollapseState().ok()).map(|s| s == ExpandCollapseState_Expanded);
                        if let Some(now) = now.filter(|n| *n != was) {
                            return Ok(format!("{r}: now {}", if now { "open" } else { "closed" }));
                        }
                        std::thread::sleep(Duration::from_millis(40));
                    }
                }
                return Ok(r);
            }
            if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                p.Toggle()?;
                return Ok("toggled".into());
            }
            if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                p.Select()?;
                return Ok("selected".into());
            }
            if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId) {
                let open = |p: &IUIAutomationExpandCollapsePattern| p.CurrentExpandCollapseState().map(|s| s == ExpandCollapseState_Expanded);
                let was = open(&p)?;
                if was { p.Collapse()? } else { p.Expand()? };
                let flipped = |p: &IUIAutomationExpandCollapsePattern| {
                    (0..10).any(|_| {
                        std::thread::sleep(Duration::from_millis(40));
                        open(p).map_or(true, |now| now != was)
                    })
                };
                let said = if was { "collapsed" } else { "expanded" };
                if flipped(&p) || seen.role != "node" {
                    return Ok(said.into());
                }
                // Part of a row (VS Code shows "src/app" as one): the row takes the press.
                let (x, y) = seen.rect.center();
                let row = st.last.iter().find(|(o, _)| o.role == "node" && o.id != id && o.rect.contains(x, y) && o.patterns.iter().any(|p| p == "select"));
                if let Some((_, row)) = row {
                    row.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)?.Select()?;
                    if flipped(&p) {
                        return Ok(format!("{said} (its row)"));
                    }
                }
                bail!("nothing changed: it is still {}", if was { "open" } else { "closed" });
            }
            if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId) {
                if p.DoDefaultAction().is_ok() {
                    return Ok("default action".into());
                }
            }
            e.SetFocus()?;
            Ok("focused (no press action)".into())
        }
    }
}

/// The physical rect of element #N from the last snapshot (for pixel fallback).
pub fn rect_of_last(elements: &[Element], id: u32) -> Option<Rect> {
    elements.iter().find(|e| e.id == id).map(|e| e.rect)
}

/// Indices of container `item` elements that duplicate an overlapping,
/// identically named interactive control (`btn`, `tab`, `radio`, etc.).
fn wrapper_item_indices<'a>(els: impl Iterator<Item = &'a Element> + Clone) -> std::collections::HashSet<usize> {
    let list: Vec<&Element> = els.collect();
    let mut drop = std::collections::HashSet::new();
    for (i, a) in list.iter().enumerate() {
        if a.role != "item" {
            continue;
        }
        let an = a.name.trim();
        if an.is_empty() {
            continue;
        }
        let (ax, ay) = a.rect.center();
        let dup = list.iter().enumerate().any(|(j, b)| {
            if i == j {
                return false;
            }
            if !matches!(b.role.as_str(), "btn" | "tab" | "radio" | "chk" | "mi" | "link" | "combo" | "edit") {
                return false;
            }
            if !b.name.trim().eq_ignore_ascii_case(an) {
                return false;
            }
            let (bx, by) = b.rect.center();
            !a.rect.intersect(&b.rect).is_empty() && (ax - bx).abs() <= 14 && (ay - by).abs() <= 14
        });
        if dup {
            drop.insert(i);
        }
    }
    drop
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_duplicate_wrapper_items_only() {
        let els = vec![
            Element { id: 1, role: "item".into(), name: "Line".into(), rect: Rect::new(400, 70, 20, 20), ..Default::default() },
            Element { id: 2, role: "btn".into(), name: "Line".into(), rect: Rect::new(401, 71, 18, 18), ..Default::default() },
            Element { id: 3, role: "item".into(), name: "Red".into(), rect: Rect::new(740, 70, 20, 20), ..Default::default() },
            Element { id: 4, role: "item".into(), name: "Line".into(), rect: Rect::new(100, 70, 20, 20), ..Default::default() },
        ];
        let drop = wrapper_item_indices(els.iter());
        assert!(drop.contains(&0));
        assert!(!drop.contains(&1));
        assert!(!drop.contains(&2));
        assert!(!drop.contains(&3));
    }
}
