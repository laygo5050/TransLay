//! 框选完成后贴在选区旁边的按钮栏。分层窗口，阴影以外的地方点下去会落到遮罩上。
//!
//! 窗口在遮罩创建时建好。弹出遮罩时不建窗口、不建字体、不建渲染目标；字体在第一次排版时才建。

use std::cell::Cell;
use std::rc::Rc;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, GdiFlush, ScreenToClient,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, PCWSTR, Result, w};

use crate::annot::{DEFAULT_COLOR, DEFAULT_LEVEL};
use crate::gfx::{self, Canvas, Gfx, UI_FONT, Vector2};

const CLASS: PCWSTR = w!("TransLay.Toolbar");
const TIP_CLASS: PCWSTR = w!("TransLay.Tip");

const BAR_H: i32 = 40;
const BAR_RADIUS: f32 = 8.0;
const BTN: i32 = 32;
const BTN_RADIUS: f32 = 6.0;
const GAP: i32 = 2;
const PAD: i32 = 4;
const SEP_W: i32 = 1;
const SEP_H: i32 = 16;
const SEP_PAD: i32 = 4;
const SHADOW: i32 = 10;
const SHADOW_SHIFT: f32 = 2.0;
const ICON: f32 = 16.0;
const LABEL: f32 = 12.0;
const LABEL_PAD: i32 = 10;
const ICON_TEXT_GAP: i32 = 4;
/// 和选区之间的间距，DIP。阴影可以压进这段空白。
const SEL_GAP: i32 = 6;
/// 属性条和按钮栏之间的间距，DIP。
const PROP_GAP: i32 = 6;
const PROP_BTN: i32 = 28;
const SWATCH: i32 = 18;
const SWATCH_GAP: i32 = 8;
const DOT_D: [f32; 3] = [4.0, 7.0, 10.0];
const RING: f32 = 2.0;
const RING_BLUE: u32 = 0x0A64D8;
const COLORS: [u32; 8] = [
    0xE53935, 0xFB8C00, 0xFDD835, 0x43A047, 0x1E88E5, 0x8E24AA, 0x212121, 0xFFFFFF,
];

thread_local! {
    static STYLE_PREFS: Cell<(u8, u32)> = const { Cell::new((DEFAULT_LEVEL, DEFAULT_COLOR)) };
}

const TIMER_TIP: usize = 1;
const TIMER_SPIN: usize = 2;
const TIP_DELAY_MS: u32 = 500;
const SPIN_MS: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Mosaic,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarCmd {
    Tool(Tool),
    Undo,
    /// 0、1、2 三档。
    Width(u8),
    Color(u32),
    Translate,
    CopyText,
    Save,
    Pin,
    Close,
    Copy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranslateState {
    Idle,
    Busy,
    Done { original: bool },
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Tool(Tool),
    Undo,
    Translate,
    CopyText,
    Save,
    Pin,
    Close,
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Item(Item),
    Width(u8),
    Color(u32),
}

struct View {
    translate: TranslateState,
    tool: Option<Tool>,
    can_undo: bool,
    hover: Option<Target>,
    pressed: Option<Target>,
    /// 转圈的起始角，度。
    spin: f32,
    icon_family: String,
    color: u32,
    width_level: u8,
}

#[derive(Clone)]
struct BarButton {
    item: Item,
    rect: RECT,
    text: Option<String>,
    tip: String,
}

#[derive(Clone, Copy)]
struct PropSwatch {
    rect: RECT,
    color: u32,
}

struct Geom {
    window: (i32, i32),
    /// 不含阴影的栏，窗口坐标。阴影在这之外，不接收鼠标。
    bar: RECT,
    buttons: Vec<BarButton>,
    seps: Vec<RECT>,
    props: Option<RECT>,
    dots: Vec<RECT>,
    swatches: Vec<PropSwatch>,
    prop_seps: Vec<RECT>,
}

struct State {
    gfx: Rc<Gfx>,
    dpi: u32,
    icon_family: String,
    translate: TranslateState,
    tool: Option<Tool>,
    can_undo: bool,
    hover: Option<Target>,
    pressed: Option<Target>,
    spin: f32,
    color: u32,
    width_level: u8,
    props: Option<RECT>,
    dots: Vec<RECT>,
    swatches: Vec<PropSwatch>,
    prop_seps: Vec<RECT>,
    tracking: bool,
    visible: bool,
    sel: RECT,
    screen: RECT,
    origin: (i32, i32),
    buttons: Vec<BarButton>,
    bar: RECT,
    tip: HWND,
    tip_on: bool,
    hand: HCURSOR,
}

pub struct Toolbar {
    hwnd: HWND,
}

impl Toolbar {
    pub fn new(hinst: HINSTANCE, gfx: Rc<Gfx>) -> Result<Toolbar> {
        unsafe { register_classes(hinst)? };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                w!("TransLay"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst),
                None,
            )?
        };
        let tip = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                TIP_CLASS,
                w!("TransLay"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst),
                None,
            )
        };
        let tip = match tip {
            Ok(tip) => tip,
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };
        let hand = match unsafe { LoadCursorW(None, IDC_HAND) } {
            Ok(hand) => hand,
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(tip);
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e);
            }
        };
        let (width_level, color) = STYLE_PREFS.with(|prefs| prefs.get());
        let state = Box::new(State {
            icon_family: pick_icon_family(&gfx),
            gfx,
            dpi: 96,
            translate: TranslateState::Idle,
            tool: None,
            can_undo: false,
            hover: None,
            pressed: None,
            spin: 0.0,
            color,
            width_level,
            props: None,
            dots: Vec::new(),
            swatches: Vec::new(),
            prop_seps: Vec::new(),
            tracking: false,
            visible: false,
            sel: RECT::default(),
            screen: RECT::default(),
            origin: (0, 0),
            buttons: Vec::new(),
            bar: RECT::default(),
            tip,
            tip_on: false,
            hand,
        });
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        }
        Ok(Toolbar { hwnd })
    }

    /// 按选区摆好并显示。screen、dpi 是选区右下角所在的屏幕。
    pub fn show(&mut self, sel: RECT, screen: RECT, dpi: u32) {
        let hwnd = self.hwnd;
        {
            let Some(state) = state_mut(hwnd) else {
                return;
            };
            state.sel = sel;
            state.screen = screen;
            state.dpi = if dpi == 0 { 96 } else { dpi };
            state.hover = None;
            state.pressed = None;
            state.tool = None;
            state.can_undo = false;
            state.spin = 0.0;
            state.tracking = false;
            state.visible = true;
        }
        hide_tip(hwnd);
        reposition(hwnd);
    }

    pub fn hide(&mut self) {
        let hwnd = self.hwnd;
        hide_tip(hwnd);
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_TIP);
            let _ = KillTimer(Some(hwnd), TIMER_SPIN);
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        if let Some(state) = state_mut(hwnd) {
            state.visible = false;
            state.hover = None;
            state.pressed = None;
            state.tracking = false;
        }
    }

    pub fn set_translate(&mut self, translate: TranslateState) {
        let hwnd = self.hwnd;
        let visible = {
            let Some(state) = state_mut(hwnd) else {
                return;
            };
            state.translate = translate;
            state.visible
        };
        sync_spin(hwnd);
        if visible {
            hide_tip(hwnd);
            reposition(hwnd);
        }
    }

    /// 画布显示之后把按钮栏重新放到最前，盖住画布、仍在提示之下。
    pub fn raise(&self) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
        if let Some(state) = state(self.hwnd)
            && state.tip_on
        {
            unsafe {
                let _ = SetWindowPos(
                    state.tip,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
    }

    pub fn tool(&self) -> Option<Tool> {
        state(self.hwnd).and_then(|s| s.tool)
    }

    pub fn color(&self) -> u32 {
        state(self.hwnd).map(|s| s.color).unwrap_or(DEFAULT_COLOR)
    }

    pub fn width_level(&self) -> u8 {
        state(self.hwnd)
            .map(|s| s.width_level)
            .unwrap_or(DEFAULT_LEVEL)
    }

    /// 再点同一个工具就是取消。快捷键和按钮共用。
    pub fn toggle_tool(&mut self, tool: Tool) {
        let hwnd = self.hwnd;
        if let Some(state) = state_mut(hwnd) {
            state.tool = if state.tool == Some(tool) {
                None
            } else {
                Some(tool)
            };
            state.hover = None;
            state.pressed = None;
        }
        hide_tip(hwnd);
        if state(hwnd).is_some_and(|s| s.visible) {
            reposition(hwnd);
        }
    }

    pub fn set_can_undo(&mut self, on: bool) {
        let hwnd = self.hwnd;
        let visible = {
            let Some(state) = state_mut(hwnd) else {
                return;
            };
            if state.can_undo == on {
                return;
            }
            state.can_undo = on;
            state.visible
        };
        if visible {
            redraw(hwnd);
        }
    }
}

impl Drop for Toolbar {
    fn drop(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }
        let hwnd = self.hwnd;
        self.hwnd = HWND(std::ptr::null_mut());
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

fn pick_icon_family(gfx: &Gfx) -> String {
    if gfx.has_family("Segoe Fluent Icons") {
        "Segoe Fluent Icons".to_string()
    } else if gfx.has_family("Segoe MDL2 Assets") {
        "Segoe MDL2 Assets".to_string()
    } else {
        "Segoe Fluent Icons".to_string()
    }
}

fn snapshot(state: &State) -> View {
    View {
        translate: state.translate.clone(),
        tool: state.tool,
        can_undo: state.can_undo,
        hover: state.hover,
        pressed: state.pressed,
        spin: state.spin,
        icon_family: state.icon_family.clone(),
        color: state.color,
        width_level: state.width_level,
    }
}

fn reposition(hwnd: HWND) {
    let (gfx, view, dpi, sel, screen) = {
        let Some(state) = state(hwnd) else {
            return;
        };
        (
            state.gfx.clone(),
            snapshot(state),
            state.dpi,
            state.sel,
            state.screen,
        )
    };
    let draft = match layout_bar(&gfx, &view, dpi, false) {
        Ok(geom) => geom,
        Err(e) => {
            eprintln!("[toolbar] layout failed: {e}");
            return;
        }
    };
    let bar_size = (
        draft.bar.right - draft.bar.left,
        draft.bar.bottom - draft.bar.top,
    );
    let props_size = draft
        .props
        .map_or((0, 0), |p| (p.right - p.left, p.bottom - p.top));
    let (above, (x, y)) = choose_props_above_and_origin(
        sel,
        screen,
        bar_size,
        props_size,
        px(SEL_GAP, dpi),
        px(PROP_GAP, dpi),
    );
    let geom = if above {
        match layout_bar(&gfx, &view, dpi, true) {
            Ok(geom) => geom,
            Err(e) => {
                eprintln!("[toolbar] layout failed: {e}");
                return;
            }
        }
    } else {
        draft
    };
    let origin = (x - geom.bar.left, y - geom.bar.top);
    let canvas = match paint_bar(&gfx, &view, dpi, &geom) {
        Ok(canvas) => canvas,
        Err(e) => {
            eprintln!("[toolbar] paint failed: {e}");
            return;
        }
    };
    if let Some(state) = state_mut(hwnd) {
        state.origin = origin;
        state.bar = geom.bar;
        state.buttons = geom.buttons;
        state.props = geom.props;
        state.dots = geom.dots;
        state.swatches = geom.swatches;
        state.prop_seps = geom.prop_seps;
    }
    if let Err(e) = blit(hwnd, origin, &canvas) {
        eprintln!("[toolbar] blit failed: {e}");
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
}

fn redraw(hwnd: HWND) {
    let (gfx, view, dpi, origin, geom) = {
        let Some(state) = state(hwnd) else {
            return;
        };
        if !state.visible {
            return;
        }
        let seps = seps_from(&state.buttons, state.bar, state.dpi);
        (
            state.gfx.clone(),
            snapshot(state),
            state.dpi,
            state.origin,
            Geom {
                window: (0, 0),
                bar: state.bar,
                buttons: state.buttons.clone(),
                seps,
                props: state.props,
                dots: state.dots.clone(),
                swatches: state.swatches.clone(),
                prop_seps: state.prop_seps.clone(),
            },
        )
    };
    // 悬停、按下、转圈不改变按钮位置，用上次排好的矩形。
    // 窗口大小以画布为准，这里用栏的外框加阴影推回来。
    let canvas = match paint_bar(&gfx, &view, dpi, &geom) {
        Ok(canvas) => canvas,
        Err(e) => {
            eprintln!("[toolbar] paint failed: {e}");
            return;
        }
    };
    if let Err(e) = blit(hwnd, origin, &canvas) {
        eprintln!("[toolbar] blit failed: {e}");
    }
}

/// 分隔线不存在按钮里。重画时按按钮组之间的空档重算，避免再存一份。
fn seps_from(buttons: &[BarButton], bar: RECT, dpi: u32) -> Vec<RECT> {
    let mut out = Vec::new();
    let line_w = px(SEP_W, dpi).max(1);
    let line_h = px(SEP_H, dpi);
    let y = bar.top + (bar.bottom - bar.top - line_h) / 2;
    for pair in buttons.windows(2) {
        if group_of(pair[0].item) == group_of(pair[1].item) {
            continue;
        }
        let gap_l = pair[0].rect.right;
        let gap_r = pair[1].rect.left;
        let x = gap_l + (gap_r - gap_l - line_w) / 2;
        out.push(RECT {
            left: x,
            top: y,
            right: x + line_w,
            bottom: y + line_h,
        });
    }
    out
}

fn group_of(item: Item) -> u8 {
    match item {
        Item::Tool(_) => 0,
        Item::Undo => 1,
        Item::Translate | Item::CopyText => 2,
        Item::Save | Item::Pin | Item::Close | Item::Copy => 3,
    }
}

fn sync_spin(hwnd: HWND) {
    let busy = state(hwnd).is_some_and(|s| matches!(s.translate, TranslateState::Busy));
    unsafe {
        if busy {
            let _ = SetTimer(Some(hwnd), TIMER_SPIN, SPIN_MS, None);
        } else {
            let _ = KillTimer(Some(hwnd), TIMER_SPIN);
        }
    }
}

fn blit(hwnd: HWND, origin: (i32, i32), canvas: &Canvas) -> Result<()> {
    let _ = canvas.pixels();
    unsafe {
        let _ = GdiFlush();
        let dst = POINT {
            x: origin.0,
            y: origin.1,
        };
        let size = SIZE {
            cx: canvas.width,
            cy: canvas.height,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            None,
            Some(&dst),
            Some(&size),
            Some(canvas.hdc()),
            Some(&src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
    }
}

fn hide_tip(hwnd: HWND) {
    let Some(state) = state_mut(hwnd) else {
        return;
    };
    state.tip_on = false;
    let tip = state.tip;
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_TIP);
        let _ = ShowWindow(tip, SW_HIDE);
    }
}

fn show_tip(hwnd: HWND) {
    let (gfx, text, anchor, screen, dpi) = {
        let Some(state) = state(hwnd) else {
            return;
        };
        let Some(Target::Item(item)) = state.hover else {
            return;
        };
        let Some(button) = state.buttons.iter().find(|b| b.item == item) else {
            return;
        };
        if button.tip.is_empty() {
            return;
        }
        (
            state.gfx.clone(),
            button.tip.clone(),
            button.rect,
            state.screen,
            state.dpi,
        )
    };
    let canvas = match paint_tip(&gfx, &text, dpi) {
        Ok(canvas) => canvas,
        Err(e) => {
            eprintln!("[toolbar] tip failed: {e}");
            return;
        }
    };
    let (ox, oy) = state(hwnd).map(|s| s.origin).unwrap_or((0, 0));
    let tip = state(hwnd).map(|s| s.tip).unwrap_or(HWND::default());
    let tw = canvas.width;
    let th = canvas.height;
    let gap = px(4, dpi);
    let cx = ox + (anchor.left + anchor.right) / 2;
    let below = oy + anchor.bottom + gap;
    let y = if i64::from(below) + i64::from(th) <= i64::from(screen.bottom) {
        below
    } else {
        oy + anchor.top - gap - th
    };
    let max_x = screen.right - tw;
    let x = if max_x < screen.left {
        screen.left
    } else {
        (cx - tw / 2).clamp(screen.left, max_x)
    };
    if blit(tip, (x, y), &canvas).is_err() {
        return;
    }
    unsafe {
        let _ = ShowWindow(tip, SW_SHOWNA);
        let _ = SetWindowPos(
            tip,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        );
    }
    if let Some(state) = state_mut(hwnd) {
        state.tip_on = true;
    }
}

fn arm_tip(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_TIP);
        let _ = SetTimer(Some(hwnd), TIMER_TIP, TIP_DELAY_MS, None);
    }
}

/// 不透明度。没有可撤销的标注时，撤销按钮用 40%。
fn content_alpha(disabled: bool) -> f32 {
    if disabled { 0.4 } else { 1.0 }
}

fn with_alpha(c: D2D1_COLOR_F, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a * alpha,
    }
}

fn scale_of(dpi: u32) -> f32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    dpi as f32 / 96.0
}

fn px(dip: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    let v = (i64::from(dip) * i64::from(dpi) + 48) / 96;
    v as i32
}

fn pxf(dip: f32, dpi: u32) -> f32 {
    dip * scale_of(dpi)
}

fn short_label(text: &str) -> String {
    let n = text.chars().count();
    if n <= 8 {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(8).collect();
        out.push('…');
        out
    }
}

fn translate_label(state: &TranslateState) -> String {
    match state {
        TranslateState::Idle => "翻译".to_string(),
        TranslateState::Busy => "翻译中".to_string(),
        TranslateState::Done { original: false } => "译文".to_string(),
        TranslateState::Done { original: true } => "原文".to_string(),
        TranslateState::Failed(text) => short_label(text),
    }
}

fn tip_text(view: &View, item: Item) -> String {
    match item {
        Item::Tool(Tool::Rect) => "矩形".to_string(),
        Item::Tool(Tool::Ellipse) => "椭圆".to_string(),
        Item::Tool(Tool::Arrow) => "箭头".to_string(),
        Item::Tool(Tool::Pen) => "画笔".to_string(),
        Item::Tool(Tool::Mosaic) => "马赛克".to_string(),
        Item::Tool(Tool::Text) => "文字".to_string(),
        Item::Undo => "撤销".to_string(),
        Item::Translate => match &view.translate {
            TranslateState::Idle => "翻译（T）".to_string(),
            TranslateState::Busy => "翻译中".to_string(),
            TranslateState::Done { original: false } => "显示原文".to_string(),
            TranslateState::Done { original: true } => "显示译文".to_string(),
            TranslateState::Failed(text) => text.clone(),
        },
        Item::CopyText => "复制译文文字".to_string(),
        Item::Save => "保存（Ctrl+S）".to_string(),
        Item::Pin => "钉在屏幕上（Ctrl+P）".to_string(),
        Item::Close => "关闭（Esc）".to_string(),
        Item::Copy => "复制图片（回车）".to_string(),
    }
}

fn icon_cp(item: Item) -> Option<u32> {
    Some(match item {
        Item::Tool(Tool::Rect) => 0xE739,
        Item::Tool(Tool::Ellipse) => return None,
        Item::Tool(Tool::Arrow) => 0xE8AD,
        Item::Tool(Tool::Pen) => 0xE70F,
        Item::Tool(Tool::Mosaic) => 0xE80A,
        Item::Tool(Tool::Text) => 0xE8D2,
        Item::Undo => 0xE7A7,
        Item::Translate => 0xF2B7,
        Item::CopyText => 0xE8C8,
        Item::Save => 0xE74E,
        Item::Pin => 0xE718,
        Item::Close => 0xE711,
        Item::Copy => 0xE73E,
    })
}

fn label_of(view: &View, item: Item) -> Option<String> {
    match item {
        Item::Translate => Some(translate_label(&view.translate)),
        Item::Copy => Some("复制".to_string()),
        _ => None,
    }
}

fn groups(view: &View) -> Vec<Vec<Item>> {
    let tools = [
        Tool::Rect,
        Tool::Ellipse,
        Tool::Arrow,
        Tool::Pen,
        Tool::Mosaic,
        Tool::Text,
    ]
    .map(Item::Tool)
    .to_vec();
    let mut translate = vec![Item::Translate];
    if matches!(view.translate, TranslateState::Done { .. }) {
        translate.push(Item::CopyText);
    }
    vec![
        tools,
        vec![Item::Undo],
        translate,
        vec![Item::Save, Item::Pin, Item::Close, Item::Copy],
    ]
}

struct Faces {
    icon: IDWriteTextFormat,
    label: IDWriteTextFormat,
}

fn faces(gfx: &Gfx, view: &View, dpi: u32) -> Result<Faces> {
    let icon = gfx.format(&view.icon_family, pxf(ICON, dpi), DWRITE_FONT_WEIGHT_NORMAL)?;
    let label = gfx.format(UI_FONT, pxf(LABEL, dpi), DWRITE_FONT_WEIGHT_NORMAL)?;
    unsafe {
        icon.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        icon.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        label.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
        label.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    }
    Ok(Faces { icon, label })
}

fn text_width(gfx: &Gfx, format: &IDWriteTextFormat, text: &str) -> Result<f32> {
    let layout = gfx.layout(text, format, 10_000.0, 1_000.0)?;
    Ok(gfx::metrics(&layout).width)
}

fn shift_rect(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    }
}

struct PropsParts {
    size: (i32, i32),
    dots: Vec<RECT>,
    swatches: Vec<PropSwatch>,
    seps: Vec<RECT>,
}

/// 属性条内容，坐标相对白底左上角。没有选中工具时不出现。马赛克不放色块。
fn layout_props(view: &View, dpi: u32) -> Option<PropsParts> {
    let tool = view.tool?;
    let pad = px(PAD, dpi);
    let gap = px(GAP, dpi);
    let btn = px(PROP_BTN, dpi).max(1);
    let h = (pad * 2 + btn).max(1);
    let mut x = pad;
    let mut dots = Vec::new();
    for level in 0..3 {
        dots.push(RECT {
            left: x,
            top: pad,
            right: x + btn,
            bottom: pad + btn,
        });
        x += btn;
        if level + 1 != 3 {
            x += gap;
        }
    }
    let mut seps = Vec::new();
    let mut swatches = Vec::new();
    if tool != Tool::Mosaic {
        let sep_slot = px(SEP_PAD, dpi) * 2 + px(SEP_W, dpi).max(1);
        let line_w = px(SEP_W, dpi).max(1);
        let line_h = px(SEP_H, dpi);
        let sx = x + (sep_slot - line_w) / 2;
        let sy = (h - line_h) / 2;
        seps.push(RECT {
            left: sx,
            top: sy,
            right: sx + line_w,
            bottom: sy + line_h,
        });
        x += sep_slot;
        let sw = px(SWATCH, dpi).max(1);
        let sw_gap = px(SWATCH_GAP, dpi);
        let sy = (h - sw) / 2;
        for (i, &color) in COLORS.iter().enumerate() {
            if i > 0 {
                x += sw_gap;
            }
            swatches.push(PropSwatch {
                rect: RECT {
                    left: x,
                    top: sy,
                    right: x + sw,
                    bottom: sy + sw,
                },
                color,
            });
            x += sw;
        }
    }
    x += pad;
    Some(PropsParts {
        size: (x.max(1), h),
        dots,
        swatches,
        seps,
    })
}

fn layout_bar(gfx: &Gfx, view: &View, dpi: u32, props_above: bool) -> Result<Geom> {
    let faces = faces(gfx, view, dpi)?;
    let margin = px(SHADOW, dpi);
    let pad = px(PAD, dpi);
    let gap = px(GAP, dpi);
    let btn = px(BTN, dpi).max(1);
    let bar_h = px(BAR_H, dpi).max(1);
    let sep_slot = px(SEP_PAD, dpi) * 2 + px(SEP_W, dpi).max(1);
    let mut buttons = Vec::new();
    let mut x = margin + pad;
    let top = margin + (bar_h - btn) / 2;
    let groups = groups(view);
    for (gi, group) in groups.iter().enumerate() {
        for (i, &item) in group.iter().enumerate() {
            if i > 0 {
                x += gap;
            }
            let text = label_of(view, item);
            let width = if let Some(text) = &text {
                let tw = text_width(gfx, &faces.label, text)?.ceil() as i32;
                (px(LABEL_PAD, dpi) * 2
                    + pxf(ICON, dpi).round() as i32
                    + px(ICON_TEXT_GAP, dpi)
                    + tw)
                    .max(btn)
            } else {
                btn
            };
            buttons.push(BarButton {
                item,
                rect: RECT {
                    left: x,
                    top,
                    right: x + width,
                    bottom: top + btn,
                },
                text,
                tip: tip_text(view, item),
            });
            x += width;
        }
        if gi + 1 != groups.len() {
            x += sep_slot;
        }
    }
    x += pad;
    let bar_w = x - margin;
    let mut bar = RECT {
        left: margin,
        top: margin,
        right: margin + bar_w,
        bottom: margin + bar_h,
    };
    let mut props_bar = None;
    let mut dots = Vec::new();
    let mut swatches = Vec::new();
    let mut prop_seps = Vec::new();
    if let Some(props) = layout_props(view, dpi) {
        let gap = px(PROP_GAP, dpi);
        if props_above {
            let dy = props.size.1 + gap;
            for button in &mut buttons {
                button.rect = shift_rect(button.rect, 0, dy);
            }
            bar.top += dy;
            bar.bottom += dy;
        }
        let origin = if props_above {
            (margin, margin)
        } else {
            (margin, bar.bottom + gap)
        };
        props_bar = Some(RECT {
            left: origin.0,
            top: origin.1,
            right: origin.0 + props.size.0,
            bottom: origin.1 + props.size.1,
        });
        dots = props
            .dots
            .into_iter()
            .map(|r| shift_rect(r, origin.0, origin.1))
            .collect();
        swatches = props
            .swatches
            .into_iter()
            .map(|s| PropSwatch {
                rect: shift_rect(s.rect, origin.0, origin.1),
                color: s.color,
            })
            .collect();
        prop_seps = props
            .seps
            .into_iter()
            .map(|r| shift_rect(r, origin.0, origin.1))
            .collect();
    }
    let seps = seps_from(&buttons, bar, dpi);
    let mut right = bar.right;
    let mut bottom = bar.bottom;
    if let Some(props) = props_bar {
        right = right.max(props.right);
        bottom = bottom.max(props.bottom);
    }
    Ok(Geom {
        window: ((right + margin).max(1), (bottom + margin).max(1)),
        bar,
        buttons,
        seps,
        props: props_bar,
        dots,
        swatches,
        prop_seps,
    })
}

fn paint_bar(gfx: &Gfx, view: &View, dpi: u32, geom: &Geom) -> Result<Canvas> {
    let (w, h) = if geom.window.0 > 0 {
        geom.window
    } else {
        let margin = px(SHADOW, dpi);
        let mut right = geom.bar.right;
        let mut bottom = geom.bar.bottom;
        if let Some(props) = geom.props {
            right = right.max(props.right);
            bottom = bottom.max(props.bottom);
        }
        ((right + margin).max(1), (bottom + margin).max(1))
    };
    let canvas = Canvas::new(gfx, w, h, true)?;
    let faces = faces(gfx, view, dpi)?;
    unsafe { canvas.rt.BeginDraw() };
    unsafe {
        canvas.rt.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
    }
    draw_shadow(&canvas, geom.bar, dpi)?;
    if let Some(props) = geom.props {
        draw_shadow(&canvas, props, dpi)?;
    }
    draw_bar(&canvas, geom.bar, dpi)?;
    if let Some(props) = geom.props {
        draw_bar(&canvas, props, dpi)?;
    }
    for button in &geom.buttons {
        draw_button(gfx, &canvas, &faces, view, button, dpi)?;
    }
    draw_seps(&canvas, &geom.seps)?;
    draw_seps(&canvas, &geom.prop_seps)?;
    draw_widths(&canvas, view, dpi, &geom.dots)?;
    draw_swatches(&canvas, view, dpi, &geom.swatches)?;
    unsafe { canvas.rt.EndDraw(None, None)? };
    Ok(canvas)
}

/// 脱离窗口画一整条栏，给测试看效果。大小由状态和 DPI 决定。
#[cfg(test)]
fn render(gfx: &Gfx, view: &View, dpi: u32, props_above: bool) -> Result<Canvas> {
    let geom = layout_bar(gfx, view, dpi, props_above)?;
    paint_bar(gfx, view, dpi, &geom)
}

fn draw_shadow(canvas: &Canvas, bar: RECT, dpi: u32) -> Result<()> {
    let sc = scale_of(dpi);
    let radius = BAR_RADIUS * sc;
    let shift = SHADOW_SHIFT * sc;
    for i in (0..8).rev() {
        let expand = (i as f32 + 1.0) * sc;
        let alpha = 0.05 * (1.0 - i as f32 / 7.0);
        if alpha <= 0.001 {
            continue;
        }
        let rect = gfx::rect_f(
            bar.left as f32 - expand,
            bar.top as f32 - expand + shift,
            bar.right as f32 + expand,
            bar.bottom as f32 + expand + shift,
        );
        let brush = canvas.brush(gfx::hex(0x000000, alpha))?;
        unsafe {
            canvas
                .rt
                .FillRoundedRectangle(&gfx::rounded(rect, radius + expand), &brush);
        }
    }
    Ok(())
}

fn draw_bar(canvas: &Canvas, bar: RECT, dpi: u32) -> Result<()> {
    let radius = BAR_RADIUS * scale_of(dpi);
    let fill = canvas.brush(gfx::hex(0xFFFFFF, 1.0))?;
    let border = canvas.brush(gfx::hex(0x000000, 0.10))?;
    let rect = gfx::rect_f(
        bar.left as f32,
        bar.top as f32,
        bar.right as f32,
        bar.bottom as f32,
    );
    let inset = gfx::rect_f(
        bar.left as f32 + 0.5,
        bar.top as f32 + 0.5,
        bar.right as f32 - 0.5,
        bar.bottom as f32 - 0.5,
    );
    unsafe {
        canvas
            .rt
            .FillRoundedRectangle(&gfx::rounded(rect, radius), &fill);
        canvas.rt.DrawRoundedRectangle(
            &gfx::rounded(inset, (radius - 0.5).max(0.0)),
            &border,
            1.0,
            None,
        );
    }
    Ok(())
}

fn draw_seps(canvas: &Canvas, seps: &[RECT]) -> Result<()> {
    let brush = canvas.brush(gfx::hex(0xE5E5E5, 1.0))?;
    for r in seps {
        let rect = gfx::rect_f(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32);
        unsafe {
            canvas.rt.FillRectangle(&rect, &brush);
        }
    }
    Ok(())
}

fn draw_widths(canvas: &Canvas, view: &View, dpi: u32, dots: &[RECT]) -> Result<()> {
    for (i, rect) in dots.iter().enumerate() {
        let level = i as u8;
        let hot = view.hover == Some(Target::Width(level));
        let down = hot && view.pressed == Some(Target::Width(level));
        if down || hot {
            let bg = canvas.brush(gfx::hex(0x000000, if down { 0.10 } else { 0.06 }))?;
            let r = gfx::rect_f(
                rect.left as f32,
                rect.top as f32,
                rect.right as f32,
                rect.bottom as f32,
            );
            unsafe {
                canvas
                    .rt
                    .FillRoundedRectangle(&gfx::rounded(r, pxf(BTN_RADIUS, dpi)), &bg);
            }
        }
        let d = pxf(DOT_D[i], dpi);
        let fill_rgb = if view.tool == Some(Tool::Mosaic) {
            0x1F1F1F
        } else {
            view.color
        };
        let fill = canvas.brush(gfx::hex(fill_rgb, 1.0))?;
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 {
                X: (rect.left + rect.right) as f32 / 2.0,
                Y: (rect.top + rect.bottom) as f32 / 2.0,
            },
            radiusX: d / 2.0,
            radiusY: d / 2.0,
        };
        unsafe {
            canvas.rt.FillEllipse(&ellipse, &fill);
        }
        if fill_rgb == 0xFFFFFF {
            let edge = canvas.brush(gfx::hex(0xD0D0D0, 1.0))?;
            unsafe {
                canvas.rt.DrawEllipse(&ellipse, &edge, 1.0, None);
            }
        }
        if level == view.width_level {
            let ring_w = pxf(RING, dpi);
            let ring = canvas.brush(gfx::hex(RING_BLUE, 1.0))?;
            let outer = D2D1_ELLIPSE {
                point: ellipse.point,
                radiusX: ellipse.radiusX + ring_w / 2.0,
                radiusY: ellipse.radiusY + ring_w / 2.0,
            };
            unsafe {
                canvas.rt.DrawEllipse(&outer, &ring, ring_w, None);
            }
        }
    }
    Ok(())
}

fn draw_swatches(canvas: &Canvas, view: &View, dpi: u32, swatches: &[PropSwatch]) -> Result<()> {
    let radius = pxf(4.0, dpi);
    for swatch in swatches {
        let r = swatch.rect;
        let rect = gfx::rect_f(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32);
        let fill = canvas.brush(gfx::hex(swatch.color, 1.0))?;
        unsafe {
            canvas
                .rt
                .FillRoundedRectangle(&gfx::rounded(rect, radius), &fill);
        }
        if swatch.color == 0xFFFFFF {
            let border = canvas.brush(gfx::hex(0xD0D0D0, 1.0))?;
            let inset = gfx::rect_f(
                rect.left + 0.5,
                rect.top + 0.5,
                rect.right - 0.5,
                rect.bottom - 0.5,
            );
            unsafe {
                canvas.rt.DrawRoundedRectangle(
                    &gfx::rounded(inset, (radius - 0.5).max(0.0)),
                    &border,
                    1.0,
                    None,
                );
            }
        }
        if view.color == swatch.color {
            let ring_rgb = if swatch.color == 0xFFFFFF || swatch.color == 0xFDD835 {
                RING_BLUE
            } else {
                swatch.color
            };
            let ring_w = pxf(RING, dpi);
            let ring = canvas.brush(gfx::hex(ring_rgb, 1.0))?;
            let outer = gfx::rect_f(
                rect.left - ring_w / 2.0,
                rect.top - ring_w / 2.0,
                rect.right + ring_w / 2.0,
                rect.bottom + ring_w / 2.0,
            );
            unsafe {
                canvas.rt.DrawRoundedRectangle(
                    &gfx::rounded(outer, radius + ring_w / 2.0),
                    &ring,
                    ring_w,
                    None,
                );
            }
        }
    }
    Ok(())
}

fn is_selected(view: &View, item: Item) -> bool {
    match item {
        Item::Tool(tool) => view.tool == Some(tool),
        Item::Translate => matches!(view.translate, TranslateState::Done { .. }),
        _ => false,
    }
}

fn item_disabled(view: &View, item: Item) -> bool {
    item == Item::Undo && !view.can_undo
}

fn button_bg(view: &View, item: Item) -> Option<D2D1_COLOR_F> {
    if item_disabled(view, item) {
        return None;
    }
    let down = view.pressed == Some(Target::Item(item)) && view.hover == Some(Target::Item(item));
    let over = view.hover == Some(Target::Item(item));
    if item == Item::Copy {
        return Some(if down {
            gfx::hex(0x0A51AD, 1.0)
        } else if over {
            gfx::hex(0x0B5CC4, 1.0)
        } else {
            gfx::hex(0x0A64D8, 1.0)
        });
    }
    if down {
        return Some(gfx::hex(0x000000, 0.10));
    }
    if over {
        return Some(gfx::hex(0x000000, 0.06));
    }
    if is_selected(view, item) {
        return Some(D2D1_COLOR_F {
            r: 10.0 / 255.0,
            g: 100.0 / 255.0,
            b: 216.0 / 255.0,
            a: 0.12,
        });
    }
    None
}

fn content_color(view: &View, item: Item) -> D2D1_COLOR_F {
    let alpha = content_alpha(item_disabled(view, item));
    let color = if item == Item::Copy {
        gfx::hex(0xFFFFFF, 1.0)
    } else if item == Item::Translate && matches!(view.translate, TranslateState::Failed(_)) {
        gfx::hex(0x6B6B6B, 1.0)
    } else if is_selected(view, item) {
        gfx::hex(0x0A64D8, 1.0)
    } else {
        gfx::hex(0x1F1F1F, 1.0)
    };
    with_alpha(color, alpha)
}

fn draw_button(
    gfx: &Gfx,
    canvas: &Canvas,
    faces: &Faces,
    view: &View,
    button: &BarButton,
    dpi: u32,
) -> Result<()> {
    let r = button.rect;
    if let Some(color) = button_bg(view, button.item) {
        let brush = canvas.brush(color)?;
        let rect = gfx::rect_f(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32);
        unsafe {
            canvas
                .rt
                .FillRoundedRectangle(&gfx::rounded(rect, pxf(BTN_RADIUS, dpi)), &brush);
        }
    }
    let color = content_color(view, button.item);
    let brush = canvas.brush(color)?;
    let icon = pxf(ICON, dpi);
    let bh = (r.bottom - r.top) as f32;
    if let Some(text) = &button.text {
        let pad = pxf(LABEL_PAD as f32, dpi);
        let gap = pxf(ICON_TEXT_GAP as f32, dpi);
        let ix = r.left as f32 + pad;
        let iy = r.top as f32 + (bh - icon) / 2.0;
        let busy = button.item == Item::Translate && matches!(view.translate, TranslateState::Busy);
        if busy {
            let blue = canvas.brush(gfx::hex(0x0A64D8, 1.0))?;
            draw_spinner(
                gfx,
                canvas,
                Vector2 {
                    X: ix + icon / 2.0,
                    Y: r.top as f32 + bh / 2.0,
                },
                icon * 0.38,
                view.spin,
                &blue,
                pxf(2.0, dpi),
            )?;
        } else if let Some(cp) = icon_cp(button.item) {
            draw_icon(
                gfx,
                canvas,
                &faces.icon,
                cp,
                gfx::rect_f(ix, iy, ix + icon, iy + icon),
                &brush,
            )?;
        }
        let tx = ix + icon + gap;
        let tw = (r.right as f32 - pad) - tx;
        draw_text(
            gfx,
            canvas,
            &faces.label,
            text,
            gfx::rect_f(tx, r.top as f32, tx + tw.max(1.0), r.top as f32 + bh),
            &brush,
        )?;
    } else if button.item == Item::Tool(Tool::Ellipse) {
        let d = pxf(14.0, dpi);
        let ellipse = D2D1_ELLIPSE {
            point: Vector2 {
                X: (r.left + r.right) as f32 / 2.0,
                Y: (r.top + r.bottom) as f32 / 2.0,
            },
            radiusX: d / 2.0,
            radiusY: d / 2.0,
        };
        unsafe {
            canvas.rt.DrawEllipse(&ellipse, &brush, pxf(1.5, dpi), None);
        }
    } else if let Some(cp) = icon_cp(button.item) {
        let ix = r.left as f32 + ((r.right - r.left) as f32 - icon) / 2.0;
        let iy = r.top as f32 + (bh - icon) / 2.0;
        draw_icon(
            gfx,
            canvas,
            &faces.icon,
            cp,
            gfx::rect_f(ix, iy, ix + icon, iy + icon),
            &brush,
        )?;
    }
    Ok(())
}

fn draw_icon(
    gfx: &Gfx,
    canvas: &Canvas,
    format: &IDWriteTextFormat,
    cp: u32,
    dest: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) -> Result<()> {
    let text = char::from_u32(cp).unwrap_or(' ').to_string();
    draw_text(gfx, canvas, format, &text, dest, brush)
}

fn draw_text(
    gfx: &Gfx,
    canvas: &Canvas,
    format: &IDWriteTextFormat,
    text: &str,
    dest: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) -> Result<()> {
    let layout = gfx.layout(
        text,
        format,
        (dest.right - dest.left).max(1.0),
        (dest.bottom - dest.top).max(1.0),
    )?;
    unsafe {
        canvas.rt.DrawTextLayout(
            Vector2 {
                X: dest.left,
                Y: dest.top,
            },
            &layout,
            brush,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
    }
    Ok(())
}

fn draw_spinner(
    gfx: &Gfx,
    canvas: &Canvas,
    center: Vector2,
    radius: f32,
    spin: f32,
    brush: &ID2D1SolidColorBrush,
    stroke: f32,
) -> Result<()> {
    let start = (spin - 90.0).to_radians();
    let sweep = 270.0_f32.to_radians();
    let p = |a: f32| Vector2 {
        X: center.X + radius * a.cos(),
        Y: center.Y + radius * a.sin(),
    };
    let geo = unsafe { gfx.d2d.CreatePathGeometry() }?;
    unsafe {
        let sink = geo.Open()?;
        sink.BeginFigure(p(start), D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p(start + sweep),
            size: D2D_SIZE_F {
                width: radius,
                height: radius,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_LARGE,
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        let style = round_stroke(gfx)?;
        canvas.rt.DrawGeometry(&geo, brush, stroke, &style);
    }
    Ok(())
}

fn round_stroke(gfx: &Gfx) -> Result<ID2D1StrokeStyle> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_ROUND,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    unsafe { gfx.d2d.CreateStrokeStyle(&props, None) }
}

fn paint_tip(gfx: &Gfx, text: &str, dpi: u32) -> Result<Canvas> {
    let format = gfx.format(UI_FONT, pxf(LABEL, dpi), DWRITE_FONT_WEIGHT_NORMAL)?;
    unsafe {
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    }
    let measure = gfx.layout(text, &format, 4_000.0, 400.0)?;
    let m = gfx::metrics(&measure);
    let pad_x = px(6, dpi);
    let pad_y = px(4, dpi);
    let w = (m.width.ceil() as i32 + pad_x * 2 + 2).max(1);
    let h = (m.height.ceil() as i32 + pad_y * 2).max(1);
    let canvas = Canvas::new(gfx, w, h, true)?;
    let bg = canvas.brush(gfx::hex(0x2B2B2B, 1.0))?;
    let fg = canvas.brush(gfx::hex(0xFFFFFF, 1.0))?;
    let layout = gfx.layout(text, &format, (w - pad_x * 2).max(1) as f32, h as f32)?;
    unsafe {
        canvas.rt.BeginDraw();
        canvas.rt.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));
        let rect = gfx::rect_f(0.0, 0.0, w as f32, h as f32);
        canvas
            .rt
            .FillRoundedRectangle(&gfx::rounded(rect, pxf(4.0, dpi)), &bg);
        canvas.rt.DrawTextLayout(
            Vector2 {
                X: pad_x as f32,
                Y: 0.0,
            },
            &layout,
            &fg,
            D2D1_DRAW_TEXT_OPTIONS_NONE,
        );
        canvas.rt.EndDraw(None, None)?;
    }
    Ok(canvas)
}

fn state<'a>(hwnd: HWND) -> Option<&'a State> {
    unsafe {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if p.is_null() { None } else { Some(&*p) }
    }
}

fn state_mut<'a>(hwnd: HWND) -> Option<&'a mut State> {
    unsafe {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
        if p.is_null() { None } else { Some(&mut *p) }
    }
}

fn lparam_pt(lparam: LPARAM) -> (i32, i32) {
    (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

fn screen_to_client(hwnd: HWND, x: i32, y: i32) -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT { x, y };
        if ScreenToClient(hwnd, &mut pt).as_bool() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}

fn cursor_client(hwnd: HWND) -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_err() {
            return None;
        }
        screen_to_client(hwnd, pt.x, pt.y)
    }
}

fn hit_target(
    buttons: &[BarButton],
    dots: &[RECT],
    swatches: &[PropSwatch],
    x: i32,
    y: i32,
) -> Option<Target> {
    let rects: Vec<RECT> = buttons.iter().map(|b| b.rect).collect();
    if let Some(i) = hit(&rects, x, y) {
        return Some(Target::Item(buttons[i].item));
    }
    for (i, rect) in dots.iter().enumerate() {
        if in_bar(*rect, x, y) {
            return Some(Target::Width(i as u8));
        }
    }
    for swatch in swatches {
        if in_bar(swatch.rect, x, y) {
            return Some(Target::Color(swatch.color));
        }
    }
    None
}

fn in_bar(bar: RECT, x: i32, y: i32) -> bool {
    x >= bar.left && x < bar.right && y >= bar.top && y < bar.bottom
}

fn track_leave(hwnd: HWND) {
    let mut ev = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    let ok = unsafe { TrackMouseEvent(&mut ev) }.is_ok();
    if let Some(state) = state_mut(hwnd) {
        state.tracking = ok;
    }
}

fn on_move(hwnd: HWND, lparam: LPARAM) {
    let (x, y) = lparam_pt(lparam);
    let (need_track, changed) = {
        let Some(state) = state_mut(hwnd) else {
            return;
        };
        let need_track = !state.tracking;
        let hover = hit_target(&state.buttons, &state.dots, &state.swatches, x, y);
        let changed = state.hover != hover;
        if changed {
            state.hover = hover;
        }
        (need_track, changed)
    };
    if need_track {
        track_leave(hwnd);
    }
    if changed {
        hide_tip(hwnd);
        if state(hwnd).is_some_and(|s| matches!(s.hover, Some(Target::Item(_)))) {
            arm_tip(hwnd);
        }
        redraw(hwnd);
    }
}

fn on_leave(hwnd: HWND) {
    let changed = if let Some(state) = state_mut(hwnd) {
        state.tracking = false;
        let changed = state.hover.is_some();
        state.hover = None;
        changed
    } else {
        false
    };
    hide_tip(hwnd);
    if changed {
        redraw(hwnd);
    }
}

fn on_down(hwnd: HWND, lparam: LPARAM) {
    let (x, y) = lparam_pt(lparam);
    hide_tip(hwnd);
    let pressed = state(hwnd).and_then(|s| hit_target(&s.buttons, &s.dots, &s.swatches, x, y));
    let ignore = match pressed {
        Some(Target::Item(Item::Translate)) => {
            state(hwnd).is_some_and(|s| matches!(s.translate, TranslateState::Busy))
        }
        Some(Target::Item(Item::Undo)) => state(hwnd).is_some_and(|s| !s.can_undo),
        _ => false,
    };
    if let Some(state) = state_mut(hwnd) {
        state.pressed = if ignore { None } else { pressed };
    }
    if ignore {
        return;
    }
    unsafe {
        SetCapture(hwnd);
    }
    redraw(hwnd);
}

fn on_up(hwnd: HWND, lparam: LPARAM) {
    let (x, y) = lparam_pt(lparam);
    let cmd = {
        let Some(state) = state_mut(hwnd) else {
            return;
        };
        let up = hit_target(&state.buttons, &state.dots, &state.swatches, x, y);
        let pressed = state.pressed;
        state.pressed = None;
        match (pressed, up) {
            (Some(hit), Some(up)) if hit == up => Some(hit),
            _ => None,
        }
    };
    unsafe {
        let _ = ReleaseCapture();
    }
    let Some(target) = cmd else {
        redraw(hwnd);
        return;
    };
    if matches!(target, Target::Item(Item::Translate))
        && state(hwnd).is_some_and(|s| matches!(s.translate, TranslateState::Busy))
    {
        redraw(hwnd);
        return;
    }
    if matches!(target, Target::Item(Item::Undo)) && state(hwnd).is_some_and(|s| !s.can_undo) {
        redraw(hwnd);
        return;
    }
    let relayout = matches!(target, Target::Item(Item::Tool(_)));
    if let Some(state) = state_mut(hwnd) {
        match target {
            Target::Item(Item::Tool(tool)) => {
                state.tool = if state.tool == Some(tool) {
                    None
                } else {
                    Some(tool)
                };
            }
            Target::Width(level) => {
                state.width_level = level.min(2);
                let color = state.color;
                STYLE_PREFS.with(|prefs| prefs.set((state.width_level, color)));
            }
            Target::Color(color) => {
                state.color = color;
                let level = state.width_level;
                STYLE_PREFS.with(|prefs| prefs.set((level, color)));
            }
            _ => {}
        }
    }
    if relayout {
        reposition(hwnd);
    } else {
        redraw(hwnd);
    }
    let cmd = match target {
        Target::Item(Item::Tool(tool)) => ToolbarCmd::Tool(tool),
        Target::Item(Item::Undo) => ToolbarCmd::Undo,
        Target::Item(Item::Translate) => ToolbarCmd::Translate,
        Target::Item(Item::CopyText) => ToolbarCmd::CopyText,
        Target::Item(Item::Save) => ToolbarCmd::Save,
        Target::Item(Item::Pin) => ToolbarCmd::Pin,
        Target::Item(Item::Close) => ToolbarCmd::Close,
        Target::Item(Item::Copy) => ToolbarCmd::Copy,
        Target::Width(level) => ToolbarCmd::Width(level),
        Target::Color(color) => ToolbarCmd::Color(color),
    };
    if crate::app::with_app(|app| app.on_toolbar(cmd)).is_none() {
        eprintln!("[toolbar] {cmd:?} dropped, app busy");
    }
}

fn on_setcursor(hwnd: HWND, lparam: LPARAM) -> bool {
    if (lparam.0 & 0xFFFF) as u32 != HTCLIENT {
        return false;
    }
    let Some((x, y)) = cursor_client(hwnd) else {
        return false;
    };
    let hand = {
        let Some(state) = state(hwnd) else {
            return false;
        };
        let target = hit_target(&state.buttons, &state.dots, &state.swatches, x, y);
        let Some(target) = target else {
            return false;
        };
        if matches!(target, Target::Item(Item::Undo)) && !state.can_undo {
            return false;
        }
        state.hand
    };
    unsafe {
        SetCursor(Some(hand));
    }
    true
}

fn on_nchittest(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    let (sx, sy) = lparam_pt(lparam);
    let inside = screen_to_client(hwnd, sx, sy)
        .and_then(|(x, y)| {
            state(hwnd)
                .map(|s| in_bar(s.bar, x, y) || s.props.is_some_and(|props| in_bar(props, x, y)))
        })
        .unwrap_or(false);
    if inside {
        LRESULT(HTCLIENT as isize)
    } else {
        LRESULT(HTTRANSPARENT as isize)
    }
}

fn on_timer(hwnd: HWND, id: usize) {
    if id == TIMER_TIP {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_TIP);
        }
        show_tip(hwnd);
        return;
    }
    if id == TIMER_SPIN {
        if let Some(state) = state_mut(hwnd) {
            state.spin = (state.spin + 18.0) % 360.0;
        }
        redraw(hwnd);
    }
}

unsafe fn register_classes(hinst: HINSTANCE) -> Result<()> {
    unsafe {
        register_one(hinst, CLASS, Some(toolbar_proc))?;
        register_one(hinst, TIP_CLASS, Some(tip_proc))?;
        Ok(())
    }
}

unsafe fn register_one(hinst: HINSTANCE, name: PCWSTR, proc: WNDPROC) -> Result<()> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: proc,
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: name,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            let e = Error::from_thread();
            if e.code() != ERROR_CLASS_ALREADY_EXISTS.to_hresult() {
                return Err(e);
            }
        }
        Ok(())
    }
}

unsafe extern "system" fn tip_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn toolbar_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DPICHANGED => LRESULT(0),
        WM_NCHITTEST => on_nchittest(hwnd, lparam),
        WM_MOUSEMOVE => {
            on_move(hwnd, lparam);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            on_leave(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if on_setcursor(hwnd, lparam) {
                LRESULT(1)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_LBUTTONDOWN => {
            on_down(hwnd, lparam);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            on_up(hwnd, lparam);
            LRESULT(0)
        }
        WM_TIMER => {
            on_timer(hwnd, wparam.0);
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_TIP);
                let _ = KillTimer(Some(hwnd), TIMER_SPIN);
            }
            let raw = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut State;
            if !raw.is_null() {
                let state = unsafe { Box::from_raw(raw) };
                unsafe {
                    let _ = DestroyWindow(state.tip);
                }
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// 按钮栏左上角（不含阴影）。sel：选区；screen：显示器矩形；size：栏的大小；gap：间距。
/// 右边和选区右边对齐，再限制在屏幕内。优先放选区下方，其次上方，都放不下就放进选区右下角。
/// 栏比屏幕还大、限制区间是空的时，贴屏幕左上角，避免 clamp 两端颠倒。
fn place(sel: RECT, screen: RECT, size: (i32, i32), gap: i32) -> (i32, i32) {
    let (w, h) = size;
    let max_x = screen.right - w;
    let x = if max_x < screen.left {
        screen.left
    } else {
        (sel.right - w).clamp(screen.left, max_x)
    };
    let y = if i64::from(sel.bottom) + i64::from(gap) + i64::from(h) <= i64::from(screen.bottom) {
        sel.bottom + gap
    } else if i64::from(sel.top) - i64::from(gap) - i64::from(h) >= i64::from(screen.top) {
        sel.top - gap - h
    } else {
        let max_y = screen.bottom - h;
        let y = sel.bottom - gap - h;
        if max_y < screen.top {
            screen.top
        } else {
            y.clamp(screen.top, max_y)
        }
    };
    (x, y)
}

/// 决定属性条放在按钮栏上方还是下方，并把按钮栏 + 属性条联合区域夹回屏幕内。
fn choose_props_above_and_origin(
    sel: RECT,
    screen: RECT,
    bar_size: (i32, i32),
    props_size: (i32, i32),
    sel_gap: i32,
    prop_gap: i32,
) -> (bool, (i32, i32)) {
    let (mut x, mut y) = place(sel, screen, bar_size, sel_gap);
    if props_size.1 <= 0 {
        return (false, (x, y));
    }
    let bar_above_sel = i64::from(y) + i64::from(bar_size.1) <= i64::from(sel.top);
    let fits_above =
        i64::from(y) - i64::from(prop_gap) - i64::from(props_size.1) >= i64::from(screen.top);
    let fits_below =
        i64::from(y) + i64::from(bar_size.1) + i64::from(prop_gap) + i64::from(props_size.1)
            <= i64::from(screen.bottom);
    let props_above = if bar_above_sel {
        fits_above
    } else {
        !fits_below && fits_above
    };

    let total_w = bar_size.0.max(props_size.0);
    let max_x = screen.right - total_w;
    x = if max_x < screen.left {
        screen.left
    } else {
        x.clamp(screen.left, max_x)
    };

    let total_h = bar_size.1 + prop_gap + props_size.1;
    let max_top = (screen.bottom - total_h).max(screen.top);
    if props_above {
        let combined_top = (y - prop_gap - props_size.1).clamp(screen.top, max_top);
        y = combined_top + prop_gap + props_size.1;
    } else {
        y = y.clamp(screen.top, max_top);
    }
    (props_above, (x, y))
}

/// 各按钮的矩形（按钮栏内坐标）。从 0 开始首尾相接，右、下边不属于这个按钮。
#[cfg(test)]
fn layout(widths: &[i32], height: i32) -> Vec<RECT> {
    let mut x = 0i32;
    widths
        .iter()
        .map(|&w| {
            let right = x.saturating_add(w);
            let rect = RECT {
                left: x,
                top: 0,
                right,
                bottom: height,
            };
            x = right;
            rect
        })
        .collect()
}

/// 点在哪个按钮上。相接的那条边算右边那个按钮。
fn hit(buttons: &[RECT], x: i32, y: i32) -> Option<usize> {
    buttons
        .iter()
        .position(|r| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rc(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    fn idle_view() -> View {
        View {
            translate: TranslateState::Idle,
            tool: None,
            can_undo: false,
            hover: None,
            pressed: None,
            spin: 0.0,
            icon_family: "Segoe Fluent Icons".to_string(),
            color: DEFAULT_COLOR,
            width_level: DEFAULT_LEVEL,
        }
    }

    #[test]
    fn place_below_when_both_sides_fit() {
        let (x, y) = place(rc(100, 100, 400, 200), rc(0, 0, 1920, 1080), (180, 32), 6);
        assert_eq!((x, y), (220, 206));
        let (_, y) = place(rc(0, 0, 200, 200), rc(0, 0, 400, 238), (100, 32), 6);
        assert_eq!(y, 206);
    }

    #[test]
    fn place_above() {
        let (x, y) = place(rc(100, 900, 400, 1050), rc(0, 0, 1920, 1080), (180, 32), 6);
        assert_eq!((x, y), (220, 862));
        let (_, y) = place(rc(0, 38, 200, 90), rc(0, 0, 400, 100), (100, 32), 6);
        assert_eq!(y, 0);
    }

    #[test]
    fn place_inside_selection() {
        let (x, y) = place(rc(50, 20, 300, 70), rc(0, 0, 800, 100), (100, 40), 6);
        assert_eq!((x, y), (200, 24));
        let (_, y) = place(rc(50, 10, 300, 40), rc(0, 0, 800, 70), (100, 40), 6);
        assert_eq!(y, 0);
        let (_, y) = place(rc(50, 20, 300, 110), rc(0, 0, 800, 100), (100, 80), 6);
        assert_eq!(y, 20);
    }

    #[test]
    fn place_clamps_left() {
        let (x, y) = place(rc(40, 100, 100, 200), rc(40, 0, 1000, 800), (200, 32), 6);
        assert_eq!((x, y), (40, 206));
        let (x, y) = place(
            rc(-1800, 100, -1700, 200),
            rc(-1920, 0, 0, 1080),
            (400, 32),
            6,
        );
        assert_eq!((x, y), (-1920, 206));
    }

    #[test]
    fn place_clamps_right() {
        let (x, y) = place(rc(700, 100, 1300, 200), rc(0, 0, 1000, 800), (200, 32), 6);
        assert_eq!((x, y), (800, 206));
        let (x, _) = place(rc(1800, 100, 1920, 200), rc(0, 0, 1920, 1080), (200, 32), 6);
        assert_eq!(x, 1720);
    }

    #[test]
    fn place_larger_than_screen_pins_to_origin() {
        let (x, y) = place(rc(10, 20, 80, 100), rc(10, 20, 100, 200), (500, 400), 4);
        assert_eq!((x, y), (10, 20));
    }

    #[test]
    fn props_bar_clamps_within_screen_edges() {
        let screen = rc(0, 0, 1920, 1080);
        let bar_size = (420, 40);
        let props_size = (360, 36);
        // 选区贴近屏幕上沿、下沿几乎满屏：按钮栏在选区上方 y=4，属性条上方放不下应切到下方且不越界
        let (above, (x, y)) = choose_props_above_and_origin(
            rc(100, 50, 800, 1070),
            screen,
            bar_size,
            props_size,
            6,
            6,
        );
        assert!(!above);
        assert!(x >= screen.left && x + bar_size.0.max(props_size.0) <= screen.right);
        assert!(y >= screen.top);
        assert!(y + bar_size.1 + 6 + props_size.1 <= screen.bottom);

        // 选区贴屏幕下沿且上方放得下：属性条放上方且不越界
        let (above, (_x, y)) = choose_props_above_and_origin(
            rc(100, 900, 800, 1080),
            screen,
            bar_size,
            props_size,
            6,
            6,
        );
        assert!(above);
        assert!(y - 6 - props_size.1 >= screen.top);
        assert!(y + bar_size.1 <= screen.bottom);

        // 选区从 top=0 开始：属性条放下方也不越界
        let (above, (_x, y)) =
            choose_props_above_and_origin(rc(100, 0, 800, 45), screen, bar_size, props_size, 6, 6);
        assert!(!above);
        assert!(y >= screen.top);
        assert!(y + bar_size.1 + 6 + props_size.1 <= screen.bottom);
    }

    #[test]
    fn layout_abuts_from_zero() {
        let rects = layout(&[40, 70, 55], 32);
        assert_eq!(
            rects,
            vec![rc(0, 0, 40, 32), rc(40, 0, 110, 32), rc(110, 0, 165, 32)]
        );
        assert_eq!(rects[0].right, rects[1].left);
        assert_eq!(rects[1].right, rects[2].left);
        assert_eq!(rects[0].left, 0);
    }

    #[test]
    fn hit_on_button_boundary_and_outside() {
        let buttons = layout(&[40, 70, 55], 32);
        assert_eq!(hit(&buttons, 0, 0), Some(0));
        assert_eq!(hit(&buttons, 39, 31), Some(0));
        assert_eq!(hit(&buttons, 40, 10), Some(1));
        assert_eq!(hit(&buttons, 109, 0), Some(1));
        assert_eq!(hit(&buttons, 110, 16), Some(2));
        assert_eq!(hit(&buttons, 164, 31), Some(2));
        assert_eq!(hit(&buttons, 165, 16), None);
        assert_eq!(hit(&buttons, 10, 32), None);
        assert_eq!(hit(&buttons, -1, 0), None);
        assert_eq!(hit(&buttons, 20, -1), None);
        assert_eq!(hit(&[], 0, 0), None);
    }

    #[test]
    fn failed_label_truncates_at_eight_chars() {
        assert_eq!(short_label("没有识别到文字"), "没有识别到文字");
        assert_eq!(short_label("没有识别到文字啊"), "没有识别到文字啊");
        assert_eq!(short_label("没有识别到文字啊啊"), "没有识别到文字啊…");
    }

    #[test]
    fn idle_bar_insets_buttons_past_the_shadow() {
        let gfx = Gfx::new().unwrap();
        let geom = layout_bar(&gfx, &idle_view(), 96, false).unwrap();
        assert_eq!(geom.buttons.len(), 12);
        assert_eq!(geom.bar.left, SHADOW);
        assert_eq!(geom.buttons[0].rect.left, SHADOW + PAD);
        assert_eq!(geom.buttons[0].item, Item::Tool(Tool::Rect));
        assert_eq!(geom.buttons.last().unwrap().item, Item::Copy);
        let copy_w =
            geom.buttons.last().unwrap().rect.right - geom.buttons.last().unwrap().rect.left;
        assert!(copy_w > BTN, "copy width {copy_w}");
        let rects: Vec<RECT> = geom.buttons.iter().map(|b| b.rect).collect();
        assert_eq!(hit(&rects, 2, 2), None);
        let r = geom.buttons[0].rect;
        assert_eq!(hit(&rects, r.left, r.top), Some(0));
        let done = View {
            translate: TranslateState::Done { original: false },
            ..idle_view()
        };
        let geom = layout_bar(&gfx, &done, 96, false).unwrap();
        assert_eq!(geom.buttons.len(), 13);
        assert!(geom.buttons.iter().any(|b| b.item == Item::CopyText));
    }

    #[test]
    fn props_bar_aligns_with_the_toolbar_and_skips_colors_for_mosaic() {
        let gfx = Gfx::new().unwrap();
        let view = View {
            tool: Some(Tool::Rect),
            width_level: 1,
            color: 0xE53935,
            ..idle_view()
        };
        let below = layout_bar(&gfx, &view, 96, false).unwrap();
        let props = below.props.unwrap();
        assert_eq!(props.left, below.bar.left);
        assert_eq!(props.top - below.bar.bottom, PROP_GAP);
        assert_eq!(below.dots.len(), 3);
        assert_eq!(below.swatches.len(), 8);
        assert!(!is_selected(&view, Item::Undo));

        let above = layout_bar(&gfx, &view, 96, true).unwrap();
        let props = above.props.unwrap();
        assert_eq!(props.left, above.bar.left);
        assert_eq!(above.bar.top - props.bottom, PROP_GAP);

        let mosaic = View {
            tool: Some(Tool::Mosaic),
            ..view
        };
        let geom = layout_bar(&gfx, &mosaic, 96, false).unwrap();
        assert_eq!(geom.dots.len(), 3);
        assert!(geom.swatches.is_empty());
        assert!(geom.prop_seps.is_empty());
    }

    /// 各状态画到 PNG，白底和深色底各一张：cargo test --release toolbar_sheet -- --ignored
    #[test]
    #[ignore]
    fn toolbar_sheet() {
        let gfx = Gfx::new().unwrap();
        let dir = gfx::tests::tmp_dir();
        let mut cases = vec![
            ("idle", idle_view()),
            (
                "busy",
                View {
                    translate: TranslateState::Busy,
                    spin: 40.0,
                    ..idle_view()
                },
            ),
            (
                "done",
                View {
                    translate: TranslateState::Done { original: false },
                    ..idle_view()
                },
            ),
            (
                "original",
                View {
                    translate: TranslateState::Done { original: true },
                    ..idle_view()
                },
            ),
            (
                "failed",
                View {
                    translate: TranslateState::Failed("没有识别到文字，请换一块再试".into()),
                    ..idle_view()
                },
            ),
            (
                "tool",
                View {
                    tool: Some(Tool::Rect),
                    ..idle_view()
                },
            ),
            (
                "hover",
                View {
                    hover: Some(Target::Item(Item::Copy)),
                    ..idle_view()
                },
            ),
        ];
        let _ = &mut cases;
        for (name, view) in cases {
            let canvas = render(&gfx, &view, 96, false).unwrap();
            for (suffix, bg) in [("light", [255, 255, 255]), ("dark", [30, 30, 30])] {
                let pixels = composite(canvas.pixels(), bg);
                gfx::tests::save_png(
                    &dir.join(format!("toolbar-{name}-{suffix}.png")),
                    canvas.width as u32,
                    canvas.height as u32,
                    &pixels,
                );
            }
        }
    }

    /// 属性条各状态：cargo test --release toolbar_props -- --ignored
    #[test]
    #[ignore]
    fn toolbar_props() {
        let gfx = Gfx::new().unwrap();
        let dir = gfx::tests::tmp_dir();
        let cases = [
            ("w0", Tool::Rect, 0u8, 0xE53935, false),
            ("w1", Tool::Arrow, 1, 0xE53935, false),
            ("w2", Tool::Pen, 2, 0x1E88E5, false),
            ("white", Tool::Rect, 1, 0xFFFFFF, false),
            ("yellow", Tool::Ellipse, 1, 0xFDD835, false),
            ("mosaic", Tool::Mosaic, 1, 0xE53935, false),
            ("text", Tool::Text, 0, 0x212121, false),
            ("above", Tool::Rect, 1, 0x43A047, true),
        ];
        for (name, tool, level, color, above) in cases {
            let view = View {
                tool: Some(tool),
                width_level: level,
                color,
                can_undo: name != "w0",
                ..idle_view()
            };
            let canvas = render(&gfx, &view, 96, above).unwrap();
            let pixels = composite(canvas.pixels(), [232, 232, 232]);
            gfx::tests::save_png(
                &dir.join(format!("toolbar-props-{name}.png")),
                canvas.width as u32,
                canvas.height as u32,
                &pixels,
            );
        }
    }

    fn composite(pixels: &[u8], bg: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(pixels.len());
        for p in pixels.chunks(4) {
            let inv = 255 - u32::from(p[3]);
            for i in 0..3 {
                let c = u32::from(p[i]) + (u32::from(bg[i]) * inv + 127) / 255;
                out.push(c.min(255) as u8);
            }
            out.push(255);
        }
        out
    }
}
