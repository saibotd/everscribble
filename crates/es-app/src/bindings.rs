// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::path::PathBuf;

use es_core::CanvasTool;
use gtk4::gdk;
use gtk4::glib::translate::{FromGlib, IntoGlib};
use gtk4::prelude::DeviceExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonDevice {
    Any,
    Mouse,
    Pen,
}

impl ButtonDevice {
    pub fn matches(self, is_stylus: bool) -> bool {
        match self {
            ButtonDevice::Any => true,
            ButtonDevice::Mouse => !is_stylus,
            ButtonDevice::Pen => is_stylus,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            ButtonDevice::Any => "any",
            ButtonDevice::Mouse => "mouse",
            ButtonDevice::Pen => "pen",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "any" => Some(ButtonDevice::Any),
            "mouse" => Some(ButtonDevice::Mouse),
            "pen" => Some(ButtonDevice::Pen),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputBinding {
    Key {
        keyval: u32,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    Button {
        button: u32,
        device: ButtonDevice,
    },
}

impl InputBinding {
    pub fn key(key: gdk::Key) -> Self {
        Self::Key {
            keyval: normalize_keyval(key),
            ctrl: false,
            shift: false,
            alt: false,
        }
    }

    pub fn key_with_mods(key: gdk::Key, mods: gdk::ModifierType) -> Self {
        Self::Key {
            keyval: normalize_keyval(key),
            ctrl: mods.contains(gdk::ModifierType::CONTROL_MASK),
            shift: mods.contains(gdk::ModifierType::SHIFT_MASK),
            alt: mods.contains(gdk::ModifierType::ALT_MASK),
        }
    }

    pub fn button(button: u32, device: ButtonDevice) -> Self {
        Self::Button { button, device }
    }

    pub fn matches_key(self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        match self {
            InputBinding::Key {
                keyval,
                ctrl,
                shift,
                alt,
            } => {
                let norm = normalize_keyval(key);
                let has_ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                let has_alt = mods.contains(gdk::ModifierType::ALT_MASK);
                let has_shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
                // Ignore Shift for punctuation keys that require Shift on some layouts
                // unless Shift was explicitly bound.
                let shift_ok = if shift {
                    has_shift
                } else {
                    !has_shift || is_shifted_symbol(norm)
                };
                norm == keyval && has_ctrl == ctrl && has_alt == alt && shift_ok
            }
            InputBinding::Button { .. } => false,
        }
    }

    pub fn matches_key_release(self, key: gdk::Key) -> bool {
        match self {
            InputBinding::Key { keyval, .. } => normalize_keyval(key) == keyval,
            InputBinding::Button { .. } => false,
        }
    }

    pub fn matches_button(self, btn: u32, is_stylus: bool) -> bool {
        match self {
            InputBinding::Button { button, device } => button == btn && device.matches(is_stylus),
            InputBinding::Key { .. } => false,
        }
    }

    pub fn display_label(self) -> String {
        match self {
            InputBinding::Key {
                keyval,
                ctrl,
                shift,
                alt,
            } => {
                let mut parts = Vec::new();
                if ctrl {
                    parts.push("Ctrl".to_string());
                }
                if alt {
                    parts.push("Alt".to_string());
                }
                if shift {
                    parts.push("Shift".to_string());
                }
                parts.push(keyval_label(keyval));
                parts.join("+")
            }
            InputBinding::Button { button, device } => match (device, button) {
                (ButtonDevice::Pen, 2) => "Pen Barrel 1 (Btn 2)".to_string(),
                (ButtonDevice::Pen, 3) => "Pen Barrel 2 (Btn 3)".to_string(),
                (ButtonDevice::Pen, n) => format!("Pen Button {n}"),
                (ButtonDevice::Mouse, 2) => "Mouse Middle (Btn 2)".to_string(),
                (ButtonDevice::Mouse, 3) => "Mouse Right (Btn 3)".to_string(),
                (ButtonDevice::Mouse, n) => format!("Mouse Button {n}"),
                (ButtonDevice::Any, 2) => "Button 2 (Middle / Pen 1)".to_string(),
                (ButtonDevice::Any, 3) => "Button 3 (Right / Pen 2)".to_string(),
                (ButtonDevice::Any, n) => format!("Button {n}"),
            },
        }
    }

    fn serialize(self) -> String {
        match self {
            InputBinding::Key {
                keyval,
                ctrl,
                shift,
                alt,
            } => {
                let mut mods = String::new();
                if ctrl {
                    mods.push('C');
                }
                if shift {
                    mods.push('S');
                }
                if alt {
                    mods.push('A');
                }
                format!("key:{keyval}:{mods}")
            }
            InputBinding::Button { button, device } => {
                format!("btn:{button}:{}", device.as_str())
            }
        }
    }

    fn deserialize(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() || s == "none" {
            return None;
        }
        let mut parts = s.split(':');
        match parts.next()? {
            "key" => {
                let keyval: u32 = parts.next()?.parse().ok()?;
                let mods = parts.next().unwrap_or("");
                Some(InputBinding::Key {
                    keyval,
                    ctrl: mods.contains('C'),
                    shift: mods.contains('S'),
                    alt: mods.contains('A'),
                })
            }
            "btn" => {
                let button: u32 = parts.next()?.parse().ok()?;
                let device = ButtonDevice::parse(parts.next().unwrap_or("any"))?;
                if button < 2 {
                    return None;
                }
                Some(InputBinding::Button { button, device })
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindableAction {
    // Canvas navigation & radial menu
    RadialMenu,
    PanCanvas,
    // Tools
    ToolPen,
    ToolBrush,
    ToolCalligraphy,
    ToolFill,
    ToolDarken,
    ToolBrighten,
    ToolEraser,
    ToolSelect,
    ToolHand,
    ToolArea,
    // Brush size & view
    BrushSmaller,
    BrushLarger,
    ToggleGrid,
    ToggleToolbar,
    ToggleAreas,
    ToggleTimeline,
    ZoomReset,
    ZoomIn,
    ZoomOut,
    ToggleDebugHud,
}

impl BindableAction {
    pub const ALL: &'static [BindableAction] = &[
        BindableAction::RadialMenu,
        BindableAction::PanCanvas,
        BindableAction::ToolPen,
        BindableAction::ToolBrush,
        BindableAction::ToolCalligraphy,
        BindableAction::ToolFill,
        BindableAction::ToolDarken,
        BindableAction::ToolBrighten,
        BindableAction::ToolEraser,
        BindableAction::ToolSelect,
        BindableAction::ToolHand,
        BindableAction::ToolArea,
        BindableAction::BrushSmaller,
        BindableAction::BrushLarger,
        BindableAction::ToggleGrid,
        BindableAction::ToggleToolbar,
        BindableAction::ToggleAreas,
        BindableAction::ToggleTimeline,
        BindableAction::ZoomReset,
        BindableAction::ZoomIn,
        BindableAction::ZoomOut,
        BindableAction::ToggleDebugHud,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::RadialMenu => "radial_menu",
            Self::PanCanvas => "pan_canvas",
            Self::ToolPen => "tool_pen",
            Self::ToolBrush => "tool_brush",
            Self::ToolCalligraphy => "tool_calligraphy",
            Self::ToolFill => "tool_fill",
            Self::ToolDarken => "tool_darken",
            Self::ToolBrighten => "tool_brighten",
            Self::ToolEraser => "tool_eraser",
            Self::ToolSelect => "tool_select",
            Self::ToolHand => "tool_hand",
            Self::ToolArea => "tool_area",
            Self::BrushSmaller => "brush_smaller",
            Self::BrushLarger => "brush_larger",
            Self::ToggleGrid => "toggle_grid",
            Self::ToggleToolbar => "toggle_toolbar",
            Self::ToggleAreas => "toggle_areas",
            Self::ToggleTimeline => "toggle_timeline",
            Self::ZoomReset => "zoom_reset",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ToggleDebugHud => "toggle_debug_hud",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|a| a.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::RadialMenu => "Radial Tool Menu",
            Self::PanCanvas => "Pan Canvas (Hold)",
            Self::ToolPen => "Pen Tool",
            Self::ToolBrush => "Brush Tool",
            Self::ToolCalligraphy => "Calligraphy Quill",
            Self::ToolFill => "Fill Tool",
            Self::ToolDarken => "Darken Brush",
            Self::ToolBrighten => "Brighten Brush",
            Self::ToolEraser => "Eraser Tool",
            Self::ToolSelect => "Select Objects",
            Self::ToolHand => "Hand (Pan) Tool",
            Self::ToolArea => "Export Area Tool",
            Self::BrushSmaller => "Decrease Brush Size",
            Self::BrushLarger => "Increase Brush Size",
            Self::ToggleGrid => "Toggle Grid",
            Self::ToggleToolbar => "Toggle Floating Toolbar",
            Self::ToggleAreas => "Export Areas Sidebar",
            Self::ToggleTimeline => "Timeline Explorer",
            Self::ZoomReset => "Reset Zoom (100%)",
            Self::ZoomIn => "Zoom In",
            Self::ZoomOut => "Zoom Out",
            Self::ToggleDebugHud => "Toggle Debug HUD",
        }
    }

    pub fn category(self) -> &'static str {
        match self {
            Self::RadialMenu | Self::PanCanvas => "Quick Menu & Navigation",
            Self::ToolPen
            | Self::ToolBrush
            | Self::ToolCalligraphy
            | Self::ToolFill
            | Self::ToolDarken
            | Self::ToolBrighten
            | Self::ToolEraser
            | Self::ToolSelect
            | Self::ToolHand
            | Self::ToolArea => "Drawing & Canvas Tools",
            Self::BrushSmaller
            | Self::BrushLarger
            | Self::ToggleGrid
            | Self::ToggleToolbar
            | Self::ToggleAreas
            | Self::ToggleTimeline
            | Self::ZoomReset
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ToggleDebugHud => "Brush & View",
        }
    }

    pub fn as_canvas_tool(self) -> Option<CanvasTool> {
        match self {
            Self::ToolPen => Some(CanvasTool::Pen),
            Self::ToolBrush => Some(CanvasTool::Brush),
            Self::ToolCalligraphy => Some(CanvasTool::Calligraphy),
            Self::ToolFill => Some(CanvasTool::Fill),
            Self::ToolDarken => Some(CanvasTool::Darken),
            Self::ToolBrighten => Some(CanvasTool::Brighten),
            Self::ToolEraser => Some(CanvasTool::Eraser),
            Self::ToolSelect => Some(CanvasTool::Select),
            Self::ToolHand => Some(CanvasTool::Hand),
            Self::ToolArea => Some(CanvasTool::Area),
            _ => None,
        }
    }
}

/// User-configurable key, mouse, and pen bindings persisted in `bindings.conf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputBindings {
    slots: HashMap<BindableAction, [Option<InputBinding>; 2]>,
}

impl Default for InputBindings {
    fn default() -> Self {
        let mut slots = HashMap::new();
        slots.insert(
            BindableAction::RadialMenu,
            [
                Some(InputBinding::key(gdk::Key::space)),
                Some(InputBinding::button(3, ButtonDevice::Pen)),
            ],
        );
        slots.insert(
            BindableAction::PanCanvas,
            [
                Some(InputBinding::button(2, ButtonDevice::Any)),
                Some(InputBinding::button(3, ButtonDevice::Mouse)),
            ],
        );
        slots.insert(
            BindableAction::ToolPen,
            [Some(InputBinding::key(gdk::Key::p)), None],
        );
        slots.insert(
            BindableAction::ToolBrush,
            [Some(InputBinding::key(gdk::Key::b)), None],
        );
        slots.insert(
            BindableAction::ToolCalligraphy,
            [Some(InputBinding::key(gdk::Key::c)), None],
        );
        slots.insert(
            BindableAction::ToolFill,
            [Some(InputBinding::key(gdk::Key::f)), None],
        );
        slots.insert(
            BindableAction::ToolDarken,
            [Some(InputBinding::key(gdk::Key::d)), None],
        );
        slots.insert(
            BindableAction::ToolBrighten,
            [Some(InputBinding::key(gdk::Key::l)), None],
        );
        slots.insert(
            BindableAction::ToolEraser,
            [Some(InputBinding::key(gdk::Key::e)), None],
        );
        slots.insert(
            BindableAction::ToolSelect,
            [Some(InputBinding::key(gdk::Key::s)), None],
        );
        slots.insert(
            BindableAction::ToolHand,
            [Some(InputBinding::key(gdk::Key::h)), None],
        );
        slots.insert(
            BindableAction::ToolArea,
            [Some(InputBinding::key(gdk::Key::a)), None],
        );
        slots.insert(
            BindableAction::BrushSmaller,
            [Some(InputBinding::key(gdk::Key::bracketleft)), None],
        );
        slots.insert(
            BindableAction::BrushLarger,
            [Some(InputBinding::key(gdk::Key::bracketright)), None],
        );
        slots.insert(
            BindableAction::ToggleGrid,
            [Some(InputBinding::key(gdk::Key::g)), None],
        );
        slots.insert(
            BindableAction::ToggleToolbar,
            [Some(InputBinding::key(gdk::Key::Tab)), None],
        );
        slots.insert(
            BindableAction::ToggleAreas,
            [Some(InputBinding::key(gdk::Key::v)), None],
        );
        slots.insert(
            BindableAction::ToggleTimeline,
            [Some(InputBinding::key(gdk::Key::t)), None],
        );
        slots.insert(
            BindableAction::ZoomReset,
            [Some(InputBinding::key(gdk::Key::_0)), None],
        );
        slots.insert(
            BindableAction::ZoomIn,
            [
                Some(InputBinding::key(gdk::Key::equal)),
                Some(InputBinding::key(gdk::Key::plus)),
            ],
        );
        slots.insert(
            BindableAction::ZoomOut,
            [Some(InputBinding::key(gdk::Key::minus)), None],
        );
        slots.insert(
            BindableAction::ToggleDebugHud,
            [Some(InputBinding::key(gdk::Key::F3)), None],
        );
        Self { slots }
    }
}

impl InputBindings {
    pub fn config_path() -> PathBuf {
        es_store::app_config_dir().join("bindings.conf")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            Self::from_config_str(&text)
        } else {
            Self::default()
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.to_config_str())
    }

    pub fn to_config_str(&self) -> String {
        let mut out = String::from("# Everscribble input bindings\n");
        for &action in BindableAction::ALL {
            let [a, b] = self.get(action);
            let sa = a.map(|x| x.serialize()).unwrap_or_else(|| "none".into());
            let sb = b.map(|x| x.serialize()).unwrap_or_else(|| "none".into());
            out.push_str(&format!("{} = {}, {}\n", action.id(), sa, sb));
        }
        out
    }

    pub fn from_config_str(text: &str) -> Self {
        let mut res = Self::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let Some(action) = BindableAction::from_id(k.trim()) else {
                continue;
            };
            let mut vals = v.split(',');
            let first = vals.next().and_then(InputBinding::deserialize);
            let second = vals.next().and_then(InputBinding::deserialize);
            res.slots.insert(action, [first, second]);
        }
        res
    }

    pub fn get(&self, action: BindableAction) -> [Option<InputBinding>; 2] {
        self.slots.get(&action).copied().unwrap_or([None, None])
    }

    pub fn set(&mut self, action: BindableAction, slot: usize, binding: Option<InputBinding>) {
        let entry = self.slots.entry(action).or_insert([None, None]);
        if slot < 2 {
            entry[slot] = binding;
        }
    }

    pub fn reset_defaults(&mut self) {
        *self = Self::default();
    }

    pub fn matches_action_key(
        &self,
        action: BindableAction,
        key: gdk::Key,
        mods: gdk::ModifierType,
    ) -> bool {
        self.get(action)
            .into_iter()
            .flatten()
            .any(|b| b.matches_key(key, mods))
    }

    pub fn matches_action_key_release(&self, action: BindableAction, key: gdk::Key) -> bool {
        self.get(action)
            .into_iter()
            .flatten()
            .any(|b| b.matches_key_release(key))
    }

    pub fn matches_action_button(
        &self,
        action: BindableAction,
        button: u32,
        is_stylus: bool,
    ) -> bool {
        self.get(action)
            .into_iter()
            .flatten()
            .any(|b| b.matches_button(button, is_stylus))
    }

    /// Returns the first action matching a pressed key (excluding `RadialMenu` and `PanCanvas`,
    /// which are handled with press/release hold semantics).
    pub fn find_key_action(
        &self,
        key: gdk::Key,
        mods: gdk::ModifierType,
    ) -> Option<BindableAction> {
        BindableAction::ALL
            .iter()
            .copied()
            .filter(|a| !matches!(a, BindableAction::RadialMenu | BindableAction::PanCanvas))
            .find(|&a| self.matches_action_key(a, key, mods))
    }

    /// Returns the first non-hold action matching a pointer/pen button press.
    pub fn find_button_action(&self, button: u32, is_stylus: bool) -> Option<BindableAction> {
        BindableAction::ALL
            .iter()
            .copied()
            .filter(|a| !matches!(a, BindableAction::RadialMenu | BindableAction::PanCanvas))
            .find(|&a| self.matches_action_button(a, button, is_stylus))
    }

    /// Returns the GDK modifier mask for any pen-pan button bindings (buttons 2..=5).
    pub fn stylus_pan_button_mask(&self) -> gdk::ModifierType {
        let mut mask = gdk::ModifierType::empty();
        for b in self.get(BindableAction::PanCanvas).into_iter().flatten() {
            if let InputBinding::Button { button, device } = b
                && device.matches(true)
            {
                match button {
                    2 => mask |= gdk::ModifierType::BUTTON2_MASK,
                    3 => mask |= gdk::ModifierType::BUTTON3_MASK,
                    4 => mask |= gdk::ModifierType::BUTTON4_MASK,
                    5 => mask |= gdk::ModifierType::BUTTON5_MASK,
                    _ => {}
                }
            }
        }
        mask
    }
}

/// Shared stylus detection used identically by canvas controllers and the binding recorder.
pub fn is_stylus_input(event: Option<&gdk::Event>, device: Option<&gdk::Device>) -> bool {
    event.and_then(|e| e.device_tool()).is_some()
        || matches!(
            device.map(|d| d.source()),
            Some(gdk::InputSource::Pen | gdk::InputSource::TabletPad)
        )
}

pub fn is_modifier_key(key: gdk::Key) -> bool {
    matches!(
        key,
        gdk::Key::Shift_L
            | gdk::Key::Shift_R
            | gdk::Key::Control_L
            | gdk::Key::Control_R
            | gdk::Key::Alt_L
            | gdk::Key::Alt_R
            | gdk::Key::Super_L
            | gdk::Key::Super_R
            | gdk::Key::Meta_L
            | gdk::Key::Meta_R
            | gdk::Key::Caps_Lock
            | gdk::Key::ISO_Level3_Shift
    )
}

fn normalize_keyval(key: gdk::Key) -> u32 {
    key.to_lower().into_glib()
}

fn is_shifted_symbol(keyval: u32) -> bool {
    let k = unsafe { gdk::Key::from_glib(keyval) };
    matches!(k, gdk::Key::plus | gdk::Key::question | gdk::Key::bar)
}

fn keyval_label(keyval: u32) -> String {
    let k = unsafe { gdk::Key::from_glib(keyval) };
    match k {
        gdk::Key::space => "Space".to_string(),
        gdk::Key::Tab => "Tab".to_string(),
        gdk::Key::Return => "Enter".to_string(),
        gdk::Key::BackSpace => "Backspace".to_string(),
        gdk::Key::Delete => "Delete".to_string(),
        gdk::Key::Escape => "Esc".to_string(),
        gdk::Key::bracketleft => "[".to_string(),
        gdk::Key::bracketright => "]".to_string(),
        gdk::Key::equal => "=".to_string(),
        gdk::Key::plus => "+".to_string(),
        gdk::Key::minus => "-".to_string(),
        _ => {
            if let Some(ch) = k.to_unicode()
                && !ch.is_control()
            {
                return ch.to_uppercase().to_string();
            }
            k.name()
                .map(|n| n.to_string())
                .unwrap_or_else(|| format!("Key({keyval})"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_config_roundtrip_preserves_keys_and_buttons() {
        let mut b = InputBindings::default();
        b.set(
            BindableAction::RadialMenu,
            0,
            Some(InputBinding::key(gdk::Key::r)),
        );
        b.set(
            BindableAction::RadialMenu,
            1,
            Some(InputBinding::button(8, ButtonDevice::Any)),
        );
        b.set(BindableAction::ToolPen, 0, None);

        let serialized = b.to_config_str();
        let loaded = InputBindings::from_config_str(&serialized);
        assert_eq!(loaded, b);
    }

    #[test]
    fn button_device_matching_separates_mouse_and_pen() {
        let b = InputBindings::default();
        assert!(b.matches_action_button(BindableAction::RadialMenu, 3, true));
        assert!(!b.matches_action_button(BindableAction::RadialMenu, 3, false));
        assert!(b.matches_action_button(BindableAction::PanCanvas, 3, false));
        assert!(b.matches_action_button(BindableAction::PanCanvas, 2, true));
        assert!(b.matches_action_button(BindableAction::PanCanvas, 2, false));
    }
}
